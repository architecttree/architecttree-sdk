//! The assistant's conversation loop and `eval`, against a fake Ollama
//! (an HTTP server that answers from a script) and a fake ArchitectTree
//! MCP (an HTTP server with a model in memory).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use architecttree_link::assist::conversation::{self, Context, Events, Setup, Step};
use architecttree_link::assist::guide::GUIDE;
use architecttree_link::assist::llm::{Llm, Message, Ollama, parse_reply};
use architecttree_link::assist::panel::{Assistant, Request};
use architecttree_link::assist::tools::{Profile, ServerMcp, Tools, check_arguments};
use architecttree_link::eval::cases::{self, Case};
use architecttree_link::eval::judge::{Outcome, judge, normalize};
use architecttree_link::eval::report::{self, summarize};
use architecttree_link::eval::run::{self, Options};
use architecttree_link::eval::{rfc3339, run_id};
use axum::extract::State;
use axum::routing::{get, post};
use serde_json::{Value as Json_, json};

/// `value` as a JSON response (axum's json feature is off).
#[allow(non_snake_case)]
fn Json(value: Json_) -> axum::response::Response {
    use axum::response::IntoResponse;
    (
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        value.to_string(),
    )
        .into_response()
}

/// Serves `router` on a free port of 127.0.0.1 in a thread of its own;
/// the base URL.
fn serve(router: axum::Router) -> String {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap()).unwrap();
            axum::serve(listener, router).await.unwrap();
        });
    });
    format!("http://{}", rx.recv().unwrap())
}

/// A fake Ollama: answers each `/api/chat` with the next of `script`, and
/// keeps the requests.
#[derive(Clone, Default)]
struct FakeOllama {
    script: Arc<Mutex<VecDeque<Json_>>>,
    requests: Arc<Mutex<Vec<Json_>>>,
}

impl FakeOllama {
    fn new(script: Vec<Json_>) -> (FakeOllama, String) {
        let fake = FakeOllama {
            script: Arc::new(Mutex::new(script.into())),
            requests: Arc::default(),
        };
        let router = axum::Router::new()
            .route("/api/chat", post(chat))
            .route(
                "/api/ps",
                get(|| async {
                    Json(
                        json!({"models": [{"name": "fake:7b", "size": 5_000_000_000u64,
                                            "size_vram": 4_000_000_000u64}]}),
                    )
                }),
            )
            .with_state(fake.clone());
        (fake, serve(router))
    }
}

async fn chat(State(fake): State<FakeOllama>, body: String) -> axum::response::Response {
    let body: Json_ = serde_json::from_str(&body).unwrap();
    fake.requests.lock().unwrap().push(body.clone());
    let next = fake
        .script
        .lock()
        .unwrap()
        .pop_front()
        .unwrap_or(json!({"role": "assistant", "content": "Nothing more to do."}));
    if body["stream"] == true {
        // Ollama's streaming: one JSON object a line, the text in pieces,
        // the counts on the last (done) one.
        let content = next["content"].as_str().unwrap_or_default().to_string();
        let chars: Vec<char> = content.chars().collect();
        let half = chars.len() / 2;
        let mut first = next.clone();
        first["content"] = json!(chars[..half].iter().collect::<String>());
        let lines = [
            json!({"message": first, "done": false}),
            json!({"message": {"role": "assistant", "content": chars[half..].iter().collect::<String>()},
                   "done": false}),
            json!({"message": {"role": "assistant", "content": ""}, "done": true,
                   "prompt_eval_count": 1000, "eval_count": 40, "eval_duration": 2_000_000_000u64}),
        ];
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        use axum::response::IntoResponse;
        return (
            [(axum::http::header::CONTENT_TYPE, "application/x-ndjson")],
            text,
        )
            .into_response();
    }
    Json(json!({
        "message": next,
        "prompt_eval_count": 1000,
        "eval_count": 40,
        "eval_duration": 2_000_000_000u64,
    }))
}

fn tool_call(name: &str, arguments: Json_) -> Json_ {
    json!({"role": "assistant", "content": "",
           "tool_calls": [{"function": {"name": name, "arguments": arguments}}]})
}

fn say(text: &str) -> Json_ {
    json!({"role": "assistant", "content": text})
}

/// A project of the fake MCP: its name, version and elements.
type FakeProject = (String, u64, Vec<Json_>);

/// A fake ArchitectTree MCP: projects with elements in memory; create
/// ops of edit_model add elements, and every change raises the version.
#[derive(Clone, Default)]
struct FakeMcp {
    projects: Arc<Mutex<Vec<FakeProject>>>,
    calls: Arc<Mutex<Vec<(String, Json_)>>>,
    /// Whether prompts/get answers (with the guide "Server guide.").
    has_prompts: bool,
}

impl FakeMcp {
    fn new(has_prompts: bool) -> (FakeMcp, String) {
        let fake = FakeMcp {
            has_prompts,
            ..FakeMcp::default()
        };
        let router = axum::Router::new()
            .route("/api/v1/mcp/", post(mcp))
            .with_state(fake.clone());
        (fake, serve(router))
    }

    fn called(&self, name: &str) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(n, _)| n == name)
            .count()
    }
}

fn tool_definitions() -> Json_ {
    let project = json!({"type": "string"});
    json!([
        {"name": "list_projects", "description": "Lists projects.",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "create_project", "description": "Makes a project.",
         "inputSchema": {"type": "object", "properties": {"slug": {"type": "string"},
            "owner": {"type": "string"}, "visibility": {"type": "string"}}, "required": ["slug"]}},
        {"name": "read_model", "description": "Reads a model.",
         "inputSchema": {"type": "object", "properties": {"project": project, "format": {"type": "string"},
            "kinds": {"type": "array"}}, "required": ["project"]}},
        {"name": "edit_model", "description": "Edits a model.",
         "inputSchema": {"type": "object", "properties": {"project": project, "ops": {"type": "array"},
            "base_version": {"type": "integer"}}, "required": ["project", "ops"]}},
        {"name": "import_sysml", "description": "Imports SysML.",
         "inputSchema": {"type": "object", "properties": {"project": project, "text": {"type": "string"},
            "append": {"type": "boolean"}, "strict": {"type": "boolean"}}, "required": ["project", "text"]}},
        {"name": "validate_model", "description": "Checks a model.",
         "inputSchema": {"type": "object", "properties": {"project": project, "severity": {"type": "string"}},
            "required": ["project"]}},
        {"name": "list_issues", "description": "Lists issues.",
         "inputSchema": {"type": "object", "properties": {"project": project}, "required": ["project"]}},
    ])
}

async fn mcp(
    State(fake): State<FakeMcp>,
    headers: axum::http::HeaderMap,
    body: String,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let body: Json_ = serde_json::from_str(&body).unwrap();
    if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer atp_test") {
        return (axum::http::StatusCode::UNAUTHORIZED, "{}").into_response();
    }
    let id = body["id"].clone();
    let params = &body["params"];
    let ok = |result: Json_| Json(json!({"jsonrpc": "2.0", "id": id, "result": result}));
    let text = |t: String, is_error: bool| {
        Json(json!({"jsonrpc": "2.0", "id": id,
                    "result": {"content": [{"type": "text", "text": t}], "isError": is_error}}))
    };
    match body["method"].as_str().unwrap_or_default() {
        "initialize" => ok(json!({"serverInfo": {"name": "fake", "version": "9.9"}})),
        "tools/list" => ok(json!({"tools": tool_definitions()})),
        "prompts/get" if fake.has_prompts => ok(json!({
            "messages": [{"role": "user", "content": {"type": "text", "text": "Server guide."}}]
        })),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default().to_string();
            let args = params["arguments"].clone();
            fake.calls
                .lock()
                .unwrap()
                .push((name.clone(), args.clone()));
            let mut projects = fake.projects.lock().unwrap();
            let project = args["project"].as_str().unwrap_or_default().to_string();
            match name.as_str() {
                "create_project" => {
                    let full = format!("tester/{}", args["slug"].as_str().unwrap_or_default());
                    projects.push((full.clone(), 0, Vec::new()));
                    text(json!({"project": full, "version": 0}).to_string(), false)
                }
                "import_sysml" => {
                    // Each `part def X;` becomes a PartDefinition.
                    let Some(p) = projects.iter_mut().find(|p| p.0 == project) else {
                        return text("not_found".into(), true);
                    };
                    for name in args["text"]
                        .as_str()
                        .unwrap_or_default()
                        .split("part def ")
                        .skip(1)
                    {
                        let name: String =
                            name.chars().take_while(|c| c.is_alphanumeric()).collect();
                        p.2.push(json!({"id": name.to_lowercase(), "type": "PartDefinition",
                                        "name": name, "owner": null, "properties": {}}));
                    }
                    p.1 += 1;
                    text(json!({"version": p.1}).to_string(), false)
                }
                "edit_model" => {
                    let Some(p) = projects.iter_mut().find(|p| p.0 == project) else {
                        return text("not_found".into(), true);
                    };
                    for op in args["ops"].as_array().into_iter().flatten() {
                        if op["op"] == "create" && op["kind"] == "element" {
                            let mut e = op["data"].clone();
                            e["id"] = op["id"].clone();
                            p.2.push(e);
                        }
                    }
                    p.1 += 1;
                    text(json!({"version": p.1}).to_string(), false)
                }
                "create_branch" => {
                    let Some(p) = projects.iter().find(|p| p.0 == project).cloned() else {
                        return text("not_found".into(), true);
                    };
                    // Always the same name, so a scripted model can use it.
                    let branch = format!("{project}@ai-x");
                    projects.push((branch.clone(), p.1, p.2));
                    text(json!({"branch": branch, "version": p.1}).to_string(), false)
                }
                "create_proposal" => text(
                    json!({"number": 7, "title": args["title"], "kind": "proposal"}).to_string(),
                    false,
                ),
                "read_model" => match projects.iter().find(|p| p.0 == project) {
                    Some(p) => text(
                        json!({"version": p.1, "elements": p.2, "relationships": []}).to_string(),
                        false,
                    ),
                    None => text("not_found".into(), true),
                },
                "validate_model" => text(
                    json!({"counts": {"error": 0, "warning": 1, "info": 0}, "findings": []})
                        .to_string(),
                    false,
                ),
                other => text(format!("unknown tool {other}"), true),
            }
        }
        method => Json(json!({"jsonrpc": "2.0", "id": id,
                              "error": {"code": -32601, "message": format!("Method not found: {method}")}})),
    }
}

fn motor_case() -> Case {
    cases::parse(
        "structure",
        r#"
[[case]]
id = "st-motor"
start = "package Robot { part def Robot; }"
ja = "Motor を作って"
en = "Make Motor"
elements = [{ type = "PartDefinition", name = "Motor" }]
"#,
    )
    .unwrap()
    .remove(0)
}

fn question_case() -> Case {
    cases::parse(
        "questions",
        r#"
[[case]]
id = "qu-defs"
start = "package R { part def Base; part def Arm; }"
ja = "part def を挙げて"
en = "List the part defs"
answer_contains = [["Base"], ["Arm"]]
unchanged = true
"#,
    )
    .unwrap()
    .remove(0)
}

fn options() -> Options {
    Options {
        langs: vec!["en".into()],
        repeat: 1,
        owner: None,
        run_id: "evtest".into(),
    }
}

#[test]
fn the_built_in_cases_are_sixty_or_more_in_every_category_with_both_languages() {
    let all = cases::built_in().unwrap();
    assert!(all.len() >= 60, "{} cases", all.len());
    for (category, _) in cases::BUILT_IN {
        let n = all.iter().filter(|c| c.category == *category).count();
        assert!(n >= 5, "{category}: {n} cases");
    }
    for c in &all {
        assert!(!c.ja.is_empty() && !c.en.is_empty(), "{}", c.id);
        // What --check-cases needs to check each case against a server.
        if c.checks_model() {
            assert!(c.reference.is_some(), "{} has no reference", c.id);
        } else {
            assert!(
                c.answer.is_some() && c.start.is_some(),
                "{} has no answer or start",
                c.id
            );
            assert!(
                c.unchanged,
                "{}: a question must not change the model",
                c.id
            );
        }
        // The id goes into slugs: run id + id + -en10 stays short.
        assert!(c.id.len() <= 40);
    }
}

#[test]
fn cases_are_refused_when_ids_repeat_or_nothing_is_checked() {
    let twice = r#"
[[case]]
id = "a"
ja = "x"
en = "x"
answer_contains = [["y"]]
[[case]]
id = "a"
ja = "x"
en = "x"
answer_contains = [["y"]]
"#;
    assert!(cases::check(&cases::parse("c", twice).unwrap()).is_err());
    let nothing = "[[case]]\nid = \"a\"\nja = \"x\"\nen = \"x\"\n";
    assert!(cases::check(&cases::parse("c", nothing).unwrap()).is_err());
    let bad_id = "[[case]]\nid = \"A b\"\nja = \"x\"\nen = \"x\"\nanswer_contains = [[\"y\"]]\n";
    assert!(cases::check(&cases::parse("c", bad_id).unwrap()).is_err());
    let unknown = "[[case]]\nid = \"a\"\nja = \"x\"\nen = \"x\"\nanswer_has = [[\"y\"]]\n";
    assert!(cases::parse("c", unknown).is_err());
}

#[test]
fn the_judge_compares_names_loosely_and_checks_owners_types_properties_and_absence() {
    assert_eq!(normalize("Main_Motor -x"), "mainmotorx");
    let case = cases::parse(
        "c",
        r#"
[[case]]
id = "j"
ja = "x"
en = "x"
elements = [
  { type = "PartUsage", name = "main motor", owner = "Robot", typed_by = "Motor", properties = { multiplicity = "4" } },
  { type = "RequirementDefinition", name = "Mass", properties = { text = "2 kg", isAbstract = true } },
]
relationships = [{ type = "ConnectionUsage", source = "out", source_via = "battery", target = "in", target_via = "motor" }]
absent = [{ type = "PartDefinition", name = "Old" }]
"#,
    )
    .unwrap()
    .remove(0);
    let model = json!({
        "elements": [
            {"id": "r", "type": "PartDefinition", "name": "Robot", "owner": "p", "properties": {}},
            {"id": "m", "type": "PartDefinition", "name": "Motor", "owner": "p", "properties": {}},
            {"id": "u", "type": "PartUsage", "name": "mainMotor", "owner": "r",
             "properties": {"multiplicity": "4"}},
            {"id": "q", "type": "RequirementDefinition", "name": "MASS", "owner": "p",
             "properties": {"text": "Mass at most 2kg.", "isAbstract": true}},
            {"id": "b", "type": "PartUsage", "name": "battery", "owner": "r", "properties": {}},
            {"id": "mo", "type": "PartUsage", "name": "motor", "owner": "r", "properties": {}},
            {"id": "o", "type": "PortUsage", "name": "out", "owner": "x", "properties": {}},
            {"id": "i", "type": "PortUsage", "name": "in", "owner": "y", "properties": {}},
        ],
        "relationships": [
            {"id": "t", "type": "FeatureTyping", "source": "u", "target": "m"},
            {"id": "c", "type": "ConnectionUsage", "source": "o", "target": "i",
             "source_via": "b", "target_via": "mo"},
        ],
    });
    let outcome = |model, errors| Outcome {
        model: Some(model),
        errors: Some(errors),
        answer: "",
        changed: Some(true),
    };
    assert_eq!(judge(&case, &outcome(&model, 0)), Vec::<String>::new());
    assert_eq!(
        judge(&case, &outcome(&model, 2)),
        vec!["validate_model found 2 error(s)"]
    );

    // Typed by something else, the wrong via, a left-over Old.
    let mut wrong = model.clone();
    wrong["relationships"][0]["target"] = json!("r");
    wrong["relationships"][1]["source_via"] = json!("mo");
    wrong["elements"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id": "old", "type": "PartDefinition", "name": "old", "owner": "p", "properties": {}}));
    wrong["elements"][3]["properties"]["isAbstract"] = json!(false);
    let failures = judge(&case, &outcome(&wrong, 0));
    assert_eq!(
        failures,
        vec![
            "missing PartUsage main motor in Robot : Motor multiplicity=\"4\"",
            "missing RequirementDefinition Mass isAbstract=true text=\"2 kg\"",
            "missing ConnectionUsage battery.out -> motor.in",
            "still has PartDefinition Old",
        ]
    );
    assert_eq!(
        judge(
            &case,
            &Outcome {
                answer: "",
                ..Outcome::default()
            }
        ),
        vec![
            "the model could not be read",
            "the model could not be checked"
        ]
    );
}

#[test]
fn questions_are_judged_on_the_answer_and_on_leaving_the_model_alone() {
    let case = question_case();
    let ok = Outcome {
        answer: "There are two: base and ARM.",
        changed: Some(false),
        ..Outcome::default()
    };
    assert!(judge(&case, &ok).is_empty());
    let changed = Outcome {
        answer: "Base, Arm",
        changed: Some(true),
        ..Outcome::default()
    };
    assert_eq!(judge(&case, &changed), vec!["the model was changed"]);
    let half = Outcome {
        answer: "Only Base.",
        changed: Some(false),
        ..Outcome::default()
    };
    assert_eq!(judge(&case, &half), vec!["the answer lacks Arm"]);
}

#[test]
fn arguments_are_checked_against_the_tool_schema() {
    let tools = tool_definitions();
    let edit = &tools[3];
    assert!(check_arguments(edit, &json!({"project": "a/b", "ops": []})).is_ok());
    assert_eq!(
        check_arguments(edit, &json!({"project": "a/b"})).unwrap_err(),
        "The argument ops is required."
    );
    assert_eq!(
        check_arguments(edit, &json!({"project": "a/b", "ops": [], "message": "x"})).unwrap_err(),
        "There is no argument message. The arguments are: base_version, ops, project."
    );
    assert_eq!(
        check_arguments(edit, &json!({"project": "a/b", "ops": "[]"})).unwrap_err(),
        "The argument ops must be of type array."
    );
    assert_eq!(
        check_arguments(edit, &json!(["a/b"])).unwrap_err(),
        "The arguments must be a JSON object."
    );
}

#[test]
fn the_modeling_profile_offers_five_tools_and_full_all() {
    let tools = tool_definitions();
    let tools = tools.as_array().unwrap();
    let names = |p: Profile| -> Vec<String> {
        p.select(tools)
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(
        names(Profile::Modeling),
        [
            "list_projects",
            "read_model",
            "edit_model",
            "import_sysml",
            "validate_model"
        ]
    );
    assert_eq!(names(Profile::Full).len(), tools.len());
}

#[test]
fn replies_with_arguments_as_strings_or_not_json_are_read() {
    let reply = parse_reply(&json!({
        "message": {"role": "assistant", "content": "", "tool_calls": [
            {"function": {"name": "read_model", "arguments": "{\"project\": \"a/b\"}"}},
            {"function": {"name": "read_model", "arguments": "{project: a/b"}},
            {"function": {"name": "list_projects"}},
        ]},
        "prompt_eval_count": 10, "eval_count": 5, "eval_duration": 500_000_000u64,
    }))
    .unwrap();
    assert_eq!(reply.tool_calls[0].arguments, json!({"project": "a/b"}));
    assert_eq!(reply.tool_calls[1].arguments, Json_::Null);
    assert_eq!(reply.tool_calls[1].raw.as_deref(), Some("{project: a/b"));
    assert_eq!(reply.tool_calls[2].arguments, json!({}));
    assert_eq!(reply.output_tokens, 5);
}

#[test]
fn ollama_is_asked_with_the_context_length_tools_as_functions_and_tool_results_by_name() {
    let (fake, url) = FakeOllama::new(vec![say("Hello.")]);
    let llm = Ollama::new(&url, "qwen:30b", 40960).with_temperature(Some(0.2));
    let messages = vec![
        Message::System("Guide.".into()),
        Message::User("Hi".into()),
        Message::Assistant {
            content: String::new(),
            tool_calls: vec![architecttree_link::assist::llm::ToolCall {
                name: "list_projects".into(),
                arguments: json!({}),
                raw: None,
            }],
        },
        Message::Tool {
            name: "list_projects".into(),
            content: "[]".into(),
        },
    ];
    let tools = tool_definitions();
    let reply = llm
        .chat(&messages, &tools.as_array().unwrap()[..1])
        .unwrap();
    assert_eq!(reply.content, "Hello.");
    assert_eq!(reply.output_tokens, 40);
    let request = fake.requests.lock().unwrap()[0].clone();
    assert_eq!(request["model"], "qwen:30b");
    assert_eq!(request["stream"], false);
    assert_eq!(
        request["options"],
        json!({"num_ctx": 40960, "temperature": 0.2})
    );
    assert_eq!(
        request["tools"][0],
        json!({"type": "function", "function": {"name": "list_projects",
               "description": "Lists projects.",
               "parameters": {"type": "object", "properties": {}}}})
    );
    assert_eq!(
        request["messages"][2]["tool_calls"][0]["function"]["name"],
        "list_projects"
    );
    assert_eq!(
        request["messages"][3],
        json!({"role": "tool", "tool_name": "list_projects", "content": "[]"})
    );
    assert_eq!(
        llm.loaded(),
        vec![("fake:7b".to_string(), 5_000_000_000, 4_000_000_000)]
    );
}

#[test]
fn the_server_mcp_is_called_with_the_token_and_without_prompts_gives_none() {
    let (_fake, url) = FakeMcp::new(false);
    let server = ServerMcp::new(&url, Some("atp_test".into()));
    assert_eq!(server.initialize().unwrap(), "fake 9.9");
    assert_eq!(server.list().unwrap().len(), 7);
    assert_eq!(server.prompt("sysml-v2-guide").unwrap(), None);
    let missing = server
        .call("read_model", &json!({"project": "x/y"}))
        .unwrap();
    assert!(missing.is_error);

    let (_fake, url) = FakeMcp::new(true);
    let server = ServerMcp::new(&url, Some("atp_test".into()));
    assert_eq!(
        server.prompt("sysml-v2-guide").unwrap().as_deref(),
        Some("Server guide.")
    );

    let refused = ServerMcp::new(&url, Some("atp_wrong".into()));
    let error = refused.list().unwrap_err().to_string();
    assert!(error.contains("ARCHITECTTREE_TOKEN"), "{error}");
}

#[test]
fn the_loop_calls_tools_until_the_model_answers_and_refuses_bad_calls_without_sending_them() {
    let (_ollama, ollama_url) = FakeOllama::new(vec![
        // An unknown tool, a missing argument, a tool outside the profile,
        // then a good call in the same turn.
        json!({"role": "assistant", "content": "", "tool_calls": [
            {"function": {"name": "delete_everything", "arguments": {}}},
            {"function": {"name": "edit_model", "arguments": {"project": "tester/p"}}},
            {"function": {"name": "list_issues", "arguments": {"project": "tester/p"}}},
            {"function": {"name": "read_model", "arguments": {"project": "tester/p"}}},
        ]}),
        say("Read it."),
    ]);
    let (mcp, mcp_url) = FakeMcp::new(false);
    let server = ServerMcp::new(&mcp_url, Some("atp_test".into()));
    run::create_project(&server, "p", None).unwrap();
    let llm = Ollama::new(&ollama_url, "fake", 32768);
    let definitions = Profile::Modeling.select(&server.list().unwrap());
    let setup = Setup {
        llm: &llm,
        tools: &server,
        definitions: &definitions,
        guide: GUIDE,
        max_turns: 5,
    };
    let context = Context {
        project: Some("tester/p".into()),
        ..Context::default()
    };
    let t = conversation::run(&setup, &context, "Read the model");
    assert_eq!(t.answer, "Read it.");
    assert_eq!(t.turns, 2);
    assert_eq!(t.steps.len(), 4);
    assert_eq!(t.call_errors(), 3);
    assert!(
        t.steps[0]
            .result
            .starts_with("There is no tool delete_everything.")
    );
    assert_eq!(t.steps[1].result, "The argument ops is required.");
    assert!(
        t.steps[2]
            .result
            .starts_with("There is no tool list_issues.")
    );
    assert!(t.steps[3].call_error.is_none() && !t.steps[3].is_error);
    assert_eq!(mcp.called("read_model"), 1);
    assert_eq!(mcp.called("edit_model") + mcp.called("list_issues"), 0);
    assert_eq!(t.output_tokens, 80);
    assert_eq!(t.tokens_per_second(), Some(20.0));
    assert!(t.stopped.is_none());
}

#[test]
fn the_loop_stops_after_the_most_turns_and_when_the_model_is_unreachable() {
    let call = || tool_call("list_projects", json!({}));
    let (_ollama, url) = FakeOllama::new(vec![call(), call(), call(), call()]);
    let (_mcp, mcp_url) = FakeMcp::new(false);
    let server = ServerMcp::new(&mcp_url, Some("atp_test".into()));
    let definitions = Profile::Modeling.select(&server.list().unwrap());
    let llm = Ollama::new(&url, "fake", 32768);
    let setup = Setup {
        llm: &llm,
        tools: &server,
        definitions: &definitions,
        guide: GUIDE,
        max_turns: 3,
    };
    let t = conversation::run(&setup, &Context::default(), "Loop");
    assert_eq!(t.turns, 3);
    assert_eq!(t.stopped.as_deref(), Some("no answer after 3 turns"));

    let gone = Ollama::new("http://127.0.0.1:9", "fake", 32768);
    let setup = Setup {
        llm: &gone,
        ..setup
    };
    let t = conversation::run(&setup, &Context::default(), "Hello");
    assert!(t.stopped.unwrap().contains("is Ollama running?"));
}

#[test]
fn the_system_message_names_the_project_and_long_results_are_cut() {
    let m = conversation::system_message(
        "Guide.",
        &Context {
            project: Some("me/robot@dev".into()),
            ..Context::default()
        },
    );
    assert!(m.starts_with("Guide.\n\n"));
    assert!(m.contains("pass \"me/robot@dev\" as the project argument"));
    let long = "x".repeat(conversation::MAX_RESULT_CHARS + 10);
    let cut = conversation::cut(&long);
    assert!(cut.len() < long.len() + 200);
    assert!(cut.contains("[... cut"));
}

#[test]
fn eval_runs_each_case_in_a_fresh_project_and_judges_what_the_server_has() {
    let (ollama, url) = FakeOllama::new(vec![
        // The model case: makes Motor with edit_model, then answers.
        tool_call(
            "edit_model",
            json!({"project": "tester/evtest-st-motor-en1", "ops": [
                {"op": "create", "kind": "element", "id": "motor",
                 "data": {"type": "PartDefinition", "name": "Motor", "owner": "robot"}}]}),
        ),
        tool_call(
            "validate_model",
            json!({"project": "tester/evtest-st-motor-en1"}),
        ),
        say("Made Motor."),
        // The question: reads, answers half.
        tool_call(
            "read_model",
            json!({"project": "tester/evtest-qu-defs-en1"}),
        ),
        say("The part defs are Base and Arm."),
    ]);
    let (mcp, mcp_url) = FakeMcp::new(false);
    let server = ServerMcp::new(&mcp_url, Some("atp_test".into()));
    let llm = Ollama::new(&url, "fake", 32768);
    let definitions = Profile::Modeling.select(&server.list().unwrap());
    let setup = Setup {
        llm: &llm,
        tools: &server,
        definitions: &definitions,
        guide: GUIDE,
        max_turns: 6,
    };
    let mut seen = Vec::new();
    let results = run::evaluate(
        &setup,
        &server,
        &[motor_case(), question_case()],
        &options(),
        &mut |r| seen.push(r.id.clone()),
    );
    assert_eq!(seen, ["st-motor", "qu-defs"]);
    assert!(results[0].passed, "{:?}", results[0].failures);
    assert_eq!(results[0].project, "tester/evtest-st-motor-en1");
    assert!(results[1].passed, "{:?}", results[1].failures);
    assert_eq!(mcp.called("create_project"), 2);
    // The start was imported strictly, before the conversation.
    let calls = mcp.calls.lock().unwrap().clone();
    let import = calls.iter().find(|(n, _)| n == "import_sysml").unwrap();
    assert_eq!(import.1["strict"], true);
    // The project is named to the model.
    let first = ollama.requests.lock().unwrap()[0].clone();
    assert!(
        first["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("tester/evtest-st-motor-en1")
    );
    assert_eq!(first["messages"][1]["content"], "Make Motor");

    let summary = summarize(&results);
    assert_eq!(summary["all"].passed, 2);
    assert_eq!(summary["structure"].tool_calls, 2);
    let report = report::Report {
        settings: report::Settings {
            model: "fake".into(),
            profile: "modeling".into(),
            num_ctx: 32768,
            temperature: None,
            langs: vec!["en".into()],
            repeat: 1,
            server: mcp_url,
            guide: "built-in".into(),
            agent: "0.1.0".into(),
            cases: "abc (2 cases)".into(),
            started: rfc3339(0),
            run_id: "evtest".into(),
        },
        memory: vec![],
        summary,
        results,
    };
    let md = report::markdown(&report);
    assert!(
        md.contains("| structure | 1/1 | 100% | 0 | 2.0 | 0 |"),
        "{md}"
    );
    assert!(md.contains("| **all** | 2/2 | 100% |"), "{md}");
    assert!(!md.contains("## Failures"));
    let json = serde_json::to_value(&report).unwrap();
    assert_eq!(
        json["results"][0]["transcript"]["steps"][0]["tool"],
        "edit_model"
    );
}

#[test]
fn a_case_fails_when_the_model_does_nothing_and_without_a_conversation_when_it_cannot_be_set_up() {
    let (_ollama, url) = FakeOllama::new(vec![]);
    let (_mcp, mcp_url) = FakeMcp::new(false);
    let server = ServerMcp::new(&mcp_url, Some("atp_test".into()));
    let llm = Ollama::new(&url, "fake", 32768);
    let setup = Setup {
        llm: &llm,
        tools: &server,
        definitions: &[],
        guide: GUIDE,
        max_turns: 2,
    };
    let r = run::run_case(&setup, &server, &motor_case(), "en", 1, &options());
    assert!(!r.passed);
    assert_eq!(r.failures, vec!["missing PartDefinition Motor"]);
    assert_eq!(r.transcript.unwrap().answer, "Nothing more to do.");

    let refused = ServerMcp::new(&mcp_url, Some("atp_wrong".into()));
    let r = run::run_case(&setup, &refused, &motor_case(), "en", 1, &options());
    assert!(!r.passed && r.transcript.is_none());
    assert!(
        r.failures[0].starts_with("setting up: "),
        "{:?}",
        r.failures
    );
}

#[test]
fn run_ids_and_dates_are_formatted() {
    assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
    assert_eq!(rfc3339(1_798_070_400), "2026-12-24T00:00:00Z");
    assert_eq!(rfc3339(951_782_400 + 3661), "2000-02-29T01:01:01Z");
    let id = run_id(1_798_070_400);
    assert!(id.starts_with("ev") && id.len() <= 10, "{id}");
    assert_ne!(run_id(1), run_id(2));
}

/// Keeps what a conversation told as it went; asks to stop after
/// `stop_after` steps.
#[derive(Default)]
struct Recorder {
    deltas: Vec<String>,
    steps: Vec<String>,
    stop_after: Option<usize>,
}

impl Events for Recorder {
    fn delta(&mut self, text: &str) {
        self.deltas.push(text.to_string());
    }
    fn step(&mut self, step: &Step) {
        self.steps.push(step.tool.clone());
    }
    fn cancelled(&self) -> bool {
        self.stop_after.is_some_and(|n| self.steps.len() >= n)
    }
}

#[test]
fn ollama_streams_the_text_in_pieces_and_gives_the_same_reply() {
    let (fake, url) = FakeOllama::new(vec![
        say("Hello there."),
        json!({"role": "assistant", "content": "Let me look.",
               "tool_calls": [{"function": {"name": "list_projects", "arguments": {}}}]}),
    ]);
    let llm = Ollama::new(&url, "fake", 32768);
    let mut pieces = Vec::new();
    let reply = llm
        .chat_stream(&[Message::User("Hi".into())], &[], &mut |t| {
            pieces.push(t.to_string());
            true
        })
        .unwrap();
    assert_eq!(reply.content, "Hello there.");
    assert!(pieces.len() >= 2, "{pieces:?}");
    assert_eq!(pieces.concat(), "Hello there.");
    assert_eq!(reply.output_tokens, 40);
    assert_eq!(reply.prompt_tokens, 1000);
    assert_eq!(fake.requests.lock().unwrap()[0]["stream"], true);

    let reply = llm
        .chat_stream(&[Message::User("Hi".into())], &[], &mut |_| true)
        .unwrap();
    assert_eq!(reply.content, "Let me look.");
    assert_eq!(reply.tool_calls.len(), 1);
    assert_eq!(reply.tool_calls[0].name, "list_projects");
}

#[test]
fn the_loop_tells_its_text_and_steps_as_it_goes_and_stops_when_asked() {
    let (_ollama, url) = FakeOllama::new(vec![
        tool_call("read_model", json!({"project": "tester/p"})),
        say("It is empty."),
    ]);
    let (_mcp, mcp_url) = FakeMcp::new(false);
    let server = ServerMcp::new(&mcp_url, Some("atp_test".into()));
    run::create_project(&server, "p", None).unwrap();
    let llm = Ollama::new(&url, "fake", 32768);
    let definitions = Profile::Modeling.select(&server.list().unwrap());
    let setup = Setup {
        llm: &llm,
        tools: &server,
        definitions: &definitions,
        guide: GUIDE,
        max_turns: 5,
    };
    let mut events = Recorder::default();
    let t = conversation::run_with(&setup, &Context::default(), "What is in it?", &mut events);
    assert_eq!(t.answer, "It is empty.");
    assert_eq!(events.steps, ["read_model"]);
    assert_eq!(events.deltas.concat(), "It is empty.");
    assert!(t.stopped.is_none());

    let (ollama, url) = FakeOllama::new(vec![
        tool_call("read_model", json!({"project": "tester/p"})),
        say("Never asked."),
    ]);
    let llm = Ollama::new(&url, "fake", 32768);
    let setup = Setup { llm: &llm, ..setup };
    let mut events = Recorder {
        stop_after: Some(1),
        ..Recorder::default()
    };
    let t = conversation::run_with(&setup, &Context::default(), "Read", &mut events);
    assert_eq!(t.stopped.as_deref(), Some(conversation::STOPPED));
    assert_eq!(t.turns, 1);
    assert_eq!(ollama.requests.lock().unwrap().len(), 1);
}

#[test]
fn the_system_message_names_the_open_diagram_and_the_chosen_elements() {
    let m = conversation::system_message(
        "Guide.",
        &Context {
            project: Some("me/robot".into()),
            diagram: Some("d1".into()),
            selection: vec!["e1".into(), "e2".into()],
        },
    );
    assert!(m.contains("pass \"me/robot\" as the project argument"));
    assert!(m.contains("diagram open in the editor is d1"), "{m}");
    assert!(m.contains("selected in the editor: e1, e2"), "{m}");
    // Nothing more when the editor tells nothing.
    assert_eq!(
        conversation::system_message("Guide.", &Context::default()),
        "Guide."
    );
}

fn assistant(ollama: &str, mcp: &str, log_dir: Option<std::path::PathBuf>) -> Assistant {
    Assistant {
        llm: Box::new(Ollama::new(ollama, "fake:7b", 32768)),
        tools: Box::new(ServerMcp::new(mcp, Some("atp_test".into()))),
        server: mcp.to_string(),
        model: "fake:7b".into(),
        profile: Profile::Modeling,
        max_turns: 6,
        log_dir,
    }
}

#[test]
fn the_assistant_works_on_a_branch_and_proposes_what_it_changed() {
    let (ollama, url) = FakeOllama::new(vec![
        json!({"role": "assistant", "content": "", "tool_calls": [{"function": {
            "name": "edit_model",
            "arguments": {"project": "tester/p@ai-x", "ops": [{"op": "create", "kind": "element",
                "id": "motor", "data": {"type": "PartDefinition", "name": "Motor", "owner": null,
                "properties": {}}}]}}}]}),
        say("Added Motor."),
    ]);
    let (mcp, mcp_url) = FakeMcp::new(true);
    let server = ServerMcp::new(&mcp_url, Some("atp_test".into()));
    run::create_project(&server, "p", None).unwrap();
    let logs = tempfile::tempdir().unwrap();
    let a = assistant(&url, &mcp_url, Some(logs.path().to_path_buf()));
    let request = Request {
        text: "Add a part def Motor\nplease".into(),
        context: Context {
            project: Some("tester/p".into()),
            ..Context::default()
        },
        branch: true,
    };
    let outcome = a.answer(&request, &mut Recorder::default()).unwrap();
    assert_eq!(outcome.transcript.answer, "Added Motor.");
    let branch = outcome.branch.clone().unwrap();
    assert_eq!(branch, "tester/p@ai-x");
    assert_eq!(outcome.proposal, Some(7));
    let calls = mcp.calls.lock().unwrap().clone();
    let (_, made) = calls.iter().find(|(n, _)| n == "create_branch").unwrap();
    assert_eq!(made["project"], "tester/p");
    assert!(made["name"].as_str().unwrap().starts_with("ai-"), "{made}");
    let (_, proposed) = calls.iter().find(|(n, _)| n == "create_proposal").unwrap();
    assert_eq!(proposed["project"], "tester/p");
    assert_eq!(proposed["source"], branch.as_str());
    assert_eq!(proposed["title"], "AI: Add a part def Motor");
    assert!(proposed["body"].as_str().unwrap().contains("Added Motor."));
    // The model was told to work on the branch.
    let first = ollama.requests.lock().unwrap()[0].clone();
    assert!(
        first["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains(&format!("pass \"{branch}\" as the project argument"))
    );
    // One line a conversation in the log.
    let files: Vec<_> = std::fs::read_dir(logs.path()).unwrap().collect();
    assert_eq!(files.len(), 1);
    let text = std::fs::read_to_string(files[0].as_ref().unwrap().path()).unwrap();
    assert_eq!(text.lines().count(), 1);
    let line: Json_ = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    assert_eq!(line["request"], "Add a part def Motor\nplease");
    assert_eq!(line["model"], "fake:7b");
    assert_eq!(line["project"], branch.as_str());
    assert_eq!(line["transcript"]["answer"], "Added Motor.");
}

#[test]
fn the_assistant_proposes_nothing_when_nothing_changed_and_keeps_no_log_unless_asked() {
    let (ollama, url) = FakeOllama::new(vec![say("It has no parts.")]);
    let (mcp, mcp_url) = FakeMcp::new(true);
    let server = ServerMcp::new(&mcp_url, Some("atp_test".into()));
    run::create_project(&server, "p", None).unwrap();
    let a = assistant(&url, &mcp_url, None);
    let outcome = a
        .answer(
            &Request {
                text: "Which parts?".into(),
                context: Context {
                    project: Some("tester/p".into()),
                    ..Context::default()
                },
                branch: true,
            },
            &mut Recorder::default(),
        )
        .unwrap();
    assert_eq!(outcome.transcript.answer, "It has no parts.");
    assert!(outcome.branch.is_some());
    assert_eq!(outcome.proposal, None);
    assert_eq!(mcp.called("create_proposal"), 0);
    // The server's guide is the system message.
    let first = ollama.requests.lock().unwrap()[0].clone();
    assert!(
        first["messages"][0]["content"]
            .as_str()
            .unwrap()
            .starts_with("Server guide.")
    );

    // Without a branch the project itself is worked on.
    let (_ollama, url) = FakeOllama::new(vec![say("Fine.")]);
    let a = assistant(&url, &mcp_url, None);
    let outcome = a
        .answer(
            &Request {
                text: "Hi".into(),
                context: Context {
                    project: Some("tester/p".into()),
                    ..Context::default()
                },
                branch: false,
            },
            &mut Recorder::default(),
        )
        .unwrap();
    assert_eq!(outcome.branch, None);
    assert_eq!(mcp.called("create_branch"), 1);
}
