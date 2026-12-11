//! The OpenRTM-aist side of the agent against a naming service and an RT
//! component played in this process over real CORBA (rustorb): the
//! component `Talker0` has an out port, an in port, an execution context
//! and a configuration set, written with DSI as OpenRTM-aist answers.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use architecttree_link::backend::Rtm;
use architecttree_link::rtm::idl::{
    CONFIGURATION, EXECUTION_CONTEXT, INPORT_CDR, PORT_SERVICE, RTC, RTOBJECT, data_type,
};
use architecttree_link::rtm::{CorbaRtm, nv_strings, value};
use rustorb_core::dii::{
    ArgMode, DynamicImplementation, DynamicServant, NamedValue, ServerRequest,
};
use rustorb_core::name::NameComponent;
use rustorb_core::{
    Any, CompletionStatus, EndpointAddr, ObjectRef, Orb, OrbOptions, Servant, SystemException,
    SystemExceptionKind, TypeCode, Value, minor,
};
use rustorb_naming::{MemoryStore, NamingService};
use serde_json::json;

fn unknown() -> SystemException {
    SystemException::new(
        SystemExceptionKind::BAD_OPERATION,
        minor::UNKNOWN_OPERATION,
        CompletionStatus::No,
    )
}

fn activate(orb: &Orb, servant: Arc<dyn Servant>) -> ObjectRef {
    let poa = orb.root_poa().unwrap();
    let id = poa.activate_object(servant).unwrap();
    poa.the_poa_manager().activate().unwrap();
    poa.id_to_reference(&id).unwrap()
}

fn nv(pairs: &[(&str, &str)]) -> Value {
    Value::List(
        pairs
            .iter()
            .map(|(k, v)| {
                Value::List(vec![
                    Value::String((*k).into()),
                    Value::Any(Box::new(Any::new(
                        TypeCode::string(0),
                        Value::String((*v).into()),
                    ))),
                ])
            })
            .collect(),
    )
}

fn arg(tc: &TypeCode, mode: ArgMode) -> NamedValue {
    NamedValue::new("a", Any::new(tc.clone(), Value::Void), mode)
}

fn field(v: &Value, i: usize) -> Value {
    match v {
        Value::List(m) => m[i].clone(),
        _ => panic!("not a struct: {v:?}"),
    }
}

/// What the component's side saw.
#[derive(Default)]
struct Seen {
    /// The agent's in port, from the out port's connector.
    inport_ior: Option<String>,
    connected: Vec<BTreeMap<String, String>>,
    disconnected: Vec<String>,
    /// What came to the component's in port.
    received: Vec<Vec<u8>>,
    config: Vec<(String, String)>,
}

/// A port: `out` takes the agent's in port from the connector; `in`
/// gives its own.
struct Port {
    out: bool,
    orb: Orb,
    seen: Arc<Mutex<Seen>>,
}

/// The component's in port's `InPortCdr`.
struct ItsInPort(Arc<Mutex<Seen>>);

impl DynamicImplementation for ItsInPort {
    fn primary_interface(&self) -> &str {
        INPORT_CDR
    }
    fn invoke(&self, r: &mut ServerRequest) -> Result<(), SystemException> {
        let args = r.arguments(vec![arg(&RTC.cdr_data, ArgMode::In)])?;
        if let Value::Octets(b) = args[0].value.value() {
            self.0.lock().unwrap().received.push(b.to_vec());
        }
        r.set_result(Any::new(RTC.port_status.clone(), Value::Enum(0)))
    }
}

impl DynamicImplementation for Port {
    fn primary_interface(&self) -> &str {
        PORT_SERVICE
    }
    fn invoke(&self, r: &mut ServerRequest) -> Result<(), SystemException> {
        match r.operation() {
            "connect" => {
                let args = r.arguments(vec![arg(&RTC.connector_profile, ArgMode::InOut)])?;
                let mut profile = args[0].value.value().clone();
                let mut props = nv_strings(&field(&profile, 3));
                let mut seen = self.seen.lock().unwrap();
                seen.connected.push(props.clone());
                if self.out {
                    seen.inport_ior = props.get("dataport.corba_cdr.inport_ior").cloned();
                } else {
                    let ours = activate(
                        &self.orb,
                        Arc::new(DynamicServant(ItsInPort(self.seen.clone()))),
                    );
                    props.insert(
                        "dataport.corba_cdr.inport_ior".into(),
                        self.orb.object_to_string(Some(&ours)).unwrap(),
                    );
                }
                drop(seen);
                if let Value::List(m) = &mut profile {
                    m[1] = Value::String("connector-1".into());
                    let pairs: Vec<(&str, &str)> = props
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.as_str()))
                        .collect();
                    m[3] = nv(&pairs);
                }
                args[0].value = Any::new(RTC.connector_profile.clone(), profile);
                r.set_result(Any::new(RTC.return_code.clone(), Value::Enum(0)))
            }
            "disconnect" => {
                let args = r.arguments(vec![arg(&RTC.unique_identifier, ArgMode::In)])?;
                if let Value::String(id) = args[0].value.value() {
                    self.seen.lock().unwrap().disconnected.push(id.clone());
                }
                r.set_result(Any::new(RTC.return_code.clone(), Value::Enum(0)))
            }
            _ => Err(unknown()),
        }
    }
}

struct Context;

impl DynamicImplementation for Context {
    fn primary_interface(&self) -> &str {
        EXECUTION_CONTEXT
    }
    fn invoke(&self, r: &mut ServerRequest) -> Result<(), SystemException> {
        match r.operation() {
            "get_component_state" => {
                r.arguments(vec![arg(&RTC.lightweight, ArgMode::In)])?;
                r.set_result(Any::new(RTC.life_cycle_state.clone(), Value::Enum(2)))
            }
            _ => Err(unknown()),
        }
    }
}

struct Configuration(Arc<Mutex<Seen>>);

impl DynamicImplementation for Configuration {
    fn primary_interface(&self) -> &str {
        CONFIGURATION
    }
    fn invoke(&self, r: &mut ServerRequest) -> Result<(), SystemException> {
        let set = |values: &[(&str, &str)]| {
            Value::List(vec![
                Value::String("default".into()),
                Value::String(String::new()),
                nv(values),
            ])
        };
        match r.operation() {
            "get_active_configuration_set" => {
                r.arguments(Vec::new())?;
                let seen = self.0.lock().unwrap();
                let gain = seen
                    .config
                    .iter()
                    .rev()
                    .find(|(k, _)| k == "gain")
                    .map(|(_, v)| v.clone())
                    .unwrap_or_else(|| "2".into());
                r.set_result(Any::new(
                    RTC.configuration_set.clone(),
                    set(&[("gain", &gain), ("name", "talker")]),
                ))
            }
            "set_configuration_set_values" => {
                let args = r.arguments(vec![arg(&RTC.configuration_set, ArgMode::In)])?;
                let values = nv_strings(&field(args[0].value.value(), 2));
                self.0.lock().unwrap().config.extend(values);
                r.set_result(Any::new(RTC.boolean.clone(), Value::Bool(true)))
            }
            "activate_configuration_set" => {
                r.arguments(vec![arg(&TypeCode::string(0), ArgMode::In)])?;
                r.set_result(Any::new(RTC.boolean.clone(), Value::Bool(true)))
            }
            _ => Err(unknown()),
        }
    }
}

struct Component {
    out_port: ObjectRef,
    in_port: ObjectRef,
    context: ObjectRef,
    configuration: ObjectRef,
}

impl DynamicImplementation for Component {
    fn primary_interface(&self) -> &str {
        RTOBJECT
    }
    fn invoke(&self, r: &mut ServerRequest) -> Result<(), SystemException> {
        let port = |name: &str, kind: &str, port_ref: &ObjectRef| {
            Value::List(vec![
                Value::String(name.into()),
                Value::List(Vec::new()),
                Value::Objref(Some(port_ref.clone())),
                Value::List(Vec::new()),
                Value::Objref(None),
                nv(&[
                    ("port.port_type", kind),
                    ("dataport.data_type", "IDL:RTC/TimedLong:1.0"),
                ]),
            ])
        };
        match r.operation() {
            "get_component_profile" => {
                r.arguments(Vec::new())?;
                let profile = Value::List(vec![
                    Value::String("Talker0".into()),
                    Value::String("Talker".into()),
                    Value::String(String::new()),
                    Value::String("1.0".into()),
                    Value::String("Acme".into()),
                    Value::String("Demo".into()),
                    Value::List(vec![
                        port("Talker0.out", "DataOutPort", &self.out_port),
                        port("Talker0.in", "DataInPort", &self.in_port),
                    ]),
                    Value::Objref(None),
                    nv(&[]),
                ]);
                r.set_result(Any::new(RTC.component_profile.clone(), profile))
            }
            "get_owned_contexts" => {
                r.arguments(Vec::new())?;
                r.set_result(Any::new(
                    RTC.execution_context_list.clone(),
                    Value::List(vec![Value::Objref(Some(self.context.clone()))]),
                ))
            }
            "get_configuration" => {
                r.arguments(Vec::new())?;
                r.set_result(Any::new(
                    RTC.configuration.clone(),
                    Value::Objref(Some(self.configuration.clone())),
                ))
            }
            _ => Err(unknown()),
        }
    }
}

struct Running {
    orb: Orb,
    naming: String,
    seen: Arc<Mutex<Seen>>,
    _service: NamingService,
}

/// A naming service with `localhost.host_cxt/Talker0.rtc` bound.
fn start() -> Running {
    let orb = Orb::with_options(OrbOptions {
        endpoints: vec![EndpointAddr {
            host: "127.0.0.1".into(),
            port: 0,
        }],
        ..OrbOptions::default()
    })
    .unwrap();
    let service = NamingService::start(&orb, MemoryStore).unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let port = |out| {
        activate(
            &orb,
            Arc::new(DynamicServant(Port {
                out,
                orb: orb.clone(),
                seen: seen.clone(),
            })),
        )
    };
    let component = Component {
        out_port: port(true),
        in_port: port(false),
        context: activate(&orb, Arc::new(DynamicServant(Context))),
        configuration: activate(&orb, Arc::new(DynamicServant(Configuration(seen.clone())))),
    };
    let rtc = activate(&orb, Arc::new(DynamicServant(component)));
    let root = service.root_context();
    let host = root
        .bind_new_context(&[NameComponent::new("localhost", "host_cxt")])
        .unwrap();
    host.bind(&[NameComponent::new("Talker0", "rtc")], &rtc)
        .unwrap();
    let (_, port) = orb.endpoints()[0].clone();
    Running {
        orb,
        naming: format!("127.0.0.1:{port}"),
        seen,
        _service: service,
    }
}

const TALKER: &str = "localhost.host_cxt/Talker0.rtc";

#[test]
fn lists_the_components_with_their_state_ports_and_configuration() {
    let r = start();
    let rtm = CorbaRtm::new(&r.naming, "127.0.0.1").unwrap();
    let g = serde_json::to_value(rtm.graph().unwrap()).unwrap();
    assert_eq!(
        g,
        json!({"components": [{
            "path": TALKER,
            "name": "Talker0",
            "typeName": "Talker",
            "state": "ACTIVE",
            "ports": [
                {"name": "Talker0.out", "kind": "DataOutPort", "type": "IDL:RTC/TimedLong:1.0"},
                {"name": "Talker0.in", "kind": "DataInPort", "type": "IDL:RTC/TimedLong:1.0"}
            ],
            "configuration": {"gain": "2", "name": "talker"}
        }]})
    );
}

#[test]
fn subscribes_with_a_connector_to_its_own_in_port() {
    let r = start();
    let rtm = CorbaRtm::new(&r.naming, "127.0.0.1").unwrap();
    // By the port's full name or its own.
    let mut sub = rtm.subscribe(&format!("{TALKER}:out"), None).unwrap();
    assert_eq!(sub.ty, "IDL:RTC/TimedLong:1.0");
    let props = r.seen.lock().unwrap().connected[0].clone();
    assert_eq!(props["dataport.interface_type"], "corba_cdr");
    assert_eq!(props["dataport.dataflow_type"], "push");
    assert_eq!(props["dataport.data_type"], "IDL:RTC/TimedLong:1.0");

    // The component writes: it puts CDR to the agent's in port.
    let ior = r.seen.lock().unwrap().inport_ior.clone().unwrap();
    let inport = r.orb.string_to_object(&ior).unwrap().unwrap();
    let tc = data_type("TimedLong").unwrap();
    let data =
        value::from_json(&tc, &json!({"tm": {"sec": 1, "nsec": 2}, "data": 42}), "v").unwrap();
    let bytes = value::encode(&tc, &data).unwrap();
    let mut req = inport.create_request("put");
    req.add_in_arg(
        "data",
        Any::new(RTC.cdr_data.clone(), Value::Octets(bytes.into())),
    );
    req.set_return_type(RTC.port_status.clone());
    req.invoke().unwrap();
    assert!(matches!(req.result().value(), Value::Enum(0)));

    let until = Instant::now() + Duration::from_secs(5);
    let got = loop {
        if let Ok(m) = sub.samples.try_recv() {
            break m;
        }
        assert!(Instant::now() < until, "no sample");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(
        got.value,
        Some(json!({"tm": {"sec": 1, "nsec": 2}, "data": 42}))
    );
    assert_eq!(got.size, 12);

    // Letting go disconnects.
    drop(sub);
    let until = Instant::now() + Duration::from_secs(5);
    while r.seen.lock().unwrap().disconnected.is_empty() {
        assert!(Instant::now() < until, "not disconnected");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(r.seen.lock().unwrap().disconnected, vec!["connector-1"]);
}

#[test]
fn writes_to_an_in_port_and_sets_the_configuration() {
    let r = start();
    let rtm = CorbaRtm::new(&r.naming, "127.0.0.1").unwrap();
    rtm.publish(&format!("{TALKER}:Talker0.in"), &json!({"data": 7}))
        .unwrap();
    rtm.publish(&format!("{TALKER}:Talker0.in"), &json!({"data": 8}))
        .unwrap();
    let seen = r.seen.lock().unwrap();
    // One connector for both.
    assert_eq!(seen.connected.len(), 1);
    let tc = data_type("TimedLong").unwrap();
    let values: Vec<_> = seen
        .received
        .iter()
        .map(|b| value::to_json(&tc, &value::decode(&tc, b, false).unwrap())["data"].clone())
        .collect();
    assert_eq!(values, vec![json!(7), json!(8)]);
    drop(seen);
    // An out port cannot be written to.
    assert!(rtm.publish(&format!("{TALKER}:out"), &json!({})).is_err());

    assert_eq!(
        rtm.get_config(TALKER, &["gain".into(), "nope".into()])
            .unwrap(),
        [("gain".into(), json!("2")), ("nope".into(), json!(null))].into()
    );
    let results = rtm
        .set_config(
            TALKER,
            &[("gain".into(), json!(3)), ("nope".into(), json!(1))].into(),
        )
        .unwrap();
    assert_eq!(results["gain"], None);
    assert!(results["nope"].is_some());
    assert_eq!(
        rtm.get_config(TALKER, &["gain".into()]).unwrap()["gain"],
        json!("3")
    );
}

#[test]
fn says_when_there_is_no_naming_service() {
    let rtm = CorbaRtm::new("127.0.0.1:1", "127.0.0.1").unwrap();
    let e = rtm.graph().unwrap_err();
    assert_eq!(serde_json::to_value(e.code).unwrap(), "not_found");
}
