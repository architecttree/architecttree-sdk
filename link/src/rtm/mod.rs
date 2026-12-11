//! OpenRTM-aist through rustorb (docs/design/live-simulation.md, 20d):
//! the RT components in the naming service, their state, ports and
//! configuration; data port subscriptions (a connector to our own
//! `InPortCdr`) and writes. No generated code: the operations are DII
//! requests and our `InPortCdr` is a DSI servant, with the TypeCodes of
//! [`idl`].

pub mod idl;
pub mod value;

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use rustorb_core::dii::{
    ArgMode, DiiRequest, DynamicImplementation, DynamicServant, NamedValue, ServerRequest,
};
use rustorb_core::name::NameComponent;
use rustorb_core::{
    Any, EndpointAddr, ObjectRef, Orb, OrbOptions, Poa, SystemException, TypeCode, Value,
};
use rustorb_naming::{BindingType, NamingContext};
use serde_json::Value as Json;
use tokio::sync::mpsc;

use crate::backend::{LinkError, Received, Rtm, Subscription};
use crate::protocol::{ErrorCode, RtmComponent, RtmGraph, RtmPort};
use idl::{INPORT_CDR, RTC, STATES};

/// How deep the naming service is searched for components.
const MAX_DEPTH: usize = 6;
/// The name our connectors have in the components.
const CONNECTOR_NAME: &str = "architecttree-link";

fn backend(e: impl std::fmt::Display) -> LinkError {
    LinkError::new(ErrorCode::Backend, e.to_string())
}

fn string_any(s: &str) -> Value {
    Value::Any(Box::new(Any::new(
        TypeCode::string(0),
        Value::String(s.into()),
    )))
}

/// An `NVList` of strings, and object references.
fn nv_list(strings: &[(&str, String)], refs: &[(&str, ObjectRef)]) -> Value {
    let mut out: Vec<Value> = strings
        .iter()
        .map(|(k, v)| Value::List(vec![Value::String((*k).into()), string_any(v)]))
        .collect();
    for (k, obj) in refs {
        out.push(Value::List(vec![
            Value::String((*k).into()),
            Value::Any(Box::new(Any::new(
                TypeCode::object(),
                Value::Objref(Some(obj.clone())),
            ))),
        ]));
    }
    Value::List(out)
}

/// The strings of an `NVList` (other values as their JSON text).
pub fn nv_strings(v: &Value) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Value::List(items) = v {
        for item in items {
            if let Value::List(nv) = item
                && let [Value::String(name), Value::Any(a)] = nv.as_slice()
            {
                let text = match a.value() {
                    Value::String(s) | Value::Chars(s) => s.clone(),
                    Value::Objref(_) => continue,
                    other => value::to_json(a.typecode(), other).to_string(),
                };
                out.insert(name.clone(), text);
            }
        }
    }
    out
}

fn member(v: &Value, i: usize) -> &Value {
    match v {
        Value::List(m) => m.get(i).unwrap_or(&Value::Void),
        _ => &Value::Void,
    }
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) | Value::Chars(s) => s.clone(),
        _ => String::new(),
    }
}

fn objref(v: &Value) -> Option<ObjectRef> {
    match v {
        Value::Objref(o) => o.clone(),
        _ => None,
    }
}

/// Sends a request with `args` (in, or inout when the flag is set) and
/// returns the result and the inout values.
fn invoke(
    target: &ObjectRef,
    op: &str,
    args: Vec<(TypeCode, Value, bool)>,
    ret: Option<&TypeCode>,
) -> Result<(Value, Vec<Value>), LinkError> {
    let mut req: DiiRequest = target.create_request(op);
    for (i, (tc, v, inout)) in args.into_iter().enumerate() {
        let name = format!("a{i}");
        let any = Any::new(tc, v);
        if inout {
            req.add_inout_arg(&name, any);
        } else {
            req.add_in_arg(&name, any);
        }
    }
    if let Some(ret) = ret {
        req.set_return_type(ret.clone());
    }
    req.invoke()
        .map_err(|e| LinkError::new(ErrorCode::Backend, format!("{op}: {e:?}")))?;
    let result = req.result().value().clone();
    let inouts = req
        .arguments()
        .iter()
        .filter(|a| a.mode == ArgMode::InOut)
        .map(|a| a.value.value().clone())
        .collect();
    Ok((result, inouts))
}

/// A port of a component, as its profile says.
#[derive(Clone, Debug)]
struct PortInfo {
    name: String,
    port_ref: Option<ObjectRef>,
    properties: BTreeMap<String, String>,
}

impl PortInfo {
    fn kind(&self) -> String {
        self.properties
            .get("port.port_type")
            .cloned()
            .unwrap_or_default()
    }

    fn data_type(&self) -> Option<String> {
        self.properties.get("dataport.data_type").cloned()
    }
}

/// Our end of a connector to a component's out port.
#[derive(Debug)]
struct Connection {
    orb: Orb,
    port_ref: ObjectRef,
    connector_id: String,
    servant: Option<Vec<u8>>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        let orb = self.orb.clone();
        let port_ref = self.port_ref.clone();
        let id = std::mem::take(&mut self.connector_id);
        let servant = self.servant.take();
        // Dropped on an async task: the calls go on a thread of their own.
        std::thread::spawn(move || {
            let _ = invoke(
                &port_ref,
                "disconnect",
                vec![(RTC.unique_identifier.clone(), Value::String(id), false)],
                Some(&RTC.return_code),
            );
            if let (Some(oid), Ok(poa)) = (servant, orb.root_poa()) {
                let _ = poa.deactivate_object(&oid);
            }
        });
    }
}

/// Our `OpenRTM::InPortCdr`: what an out port pushes comes here.
struct InPort {
    tc: Option<TypeCode>,
    big: bool,
    samples: mpsc::Sender<Received>,
}

impl DynamicImplementation for InPort {
    fn primary_interface(&self) -> &str {
        INPORT_CDR
    }

    fn invoke(&self, request: &mut ServerRequest) -> Result<(), SystemException> {
        if request.operation() != "put" {
            return Err(SystemException::new(
                rustorb_core::SystemExceptionKind::BAD_OPERATION,
                rustorb_core::minor::UNKNOWN_OPERATION,
                rustorb_core::CompletionStatus::No,
            ));
        }
        let args = request.arguments(vec![NamedValue::new(
            "data",
            Any::new(RTC.cdr_data.clone(), Value::Void),
            ArgMode::In,
        )])?;
        let bytes: Vec<u8> = match args[0].value.value() {
            Value::Octets(b) => b.to_vec(),
            _ => Vec::new(),
        };
        let value = self.tc.as_ref().and_then(|tc| {
            value::decode(tc, &bytes, self.big)
                .ok()
                .map(|v| value::to_json(tc, &v))
        });
        // A slow browser loses samples, not the component's time.
        let _ = self.samples.try_send(Received {
            at: SystemTime::now(),
            value,
            size: bytes.len(),
        });
        request.set_result(Any::new(RTC.port_status.clone(), Value::Enum(0)))
    }
}

/// A connector to a component's in port, kept to write to it.
#[derive(Debug)]
struct Writer {
    target: ObjectRef,
    tc: TypeCode,
    _connection: Connection,
}

/// OpenRTM-aist through a naming service.
pub struct CorbaRtm {
    orb: Orb,
    naming: String,
    writers: Mutex<HashMap<String, Arc<Writer>>>,
}

impl std::fmt::Debug for CorbaRtm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CorbaRtm")
            .field("naming", &self.naming)
            .finish_non_exhaustive()
    }
}

/// `host:port` as the naming service's corbaloc.
pub fn naming_url(naming: &str) -> String {
    if naming.starts_with("corbaloc:") || naming.starts_with("IOR:") {
        naming.to_string()
    } else if naming.contains(':') {
        format!("corbaloc:iiop:{naming}/NameService")
    } else {
        format!("corbaloc:iiop:{naming}:2809/NameService")
    }
}

impl CorbaRtm {
    /// Talks to the naming service at `naming` (`host:port`, a corbaloc
    /// or an IOR); our in ports listen on `host` (127.0.0.1 unless the
    /// components run elsewhere).
    pub fn new(naming: &str, host: &str) -> Result<CorbaRtm, LinkError> {
        let orb = Orb::with_options(OrbOptions {
            endpoints: vec![EndpointAddr {
                host: host.into(),
                port: 0,
            }],
            connect_timeout: Some(Duration::from_secs(2)),
            request_timeout: Some(Duration::from_secs(5)),
            ..OrbOptions::default()
        })
        .map_err(backend)?;
        let poa = orb.root_poa().map_err(backend)?;
        poa.the_poa_manager()
            .activate()
            .map_err(|e| backend(format!("{e:?}")))?;
        Ok(CorbaRtm {
            orb,
            naming: naming_url(naming),
            writers: Mutex::new(HashMap::new()),
        })
    }

    /// The ORB (for tests that run components in the same process).
    pub fn orb(&self) -> &Orb {
        &self.orb
    }

    fn poa(&self) -> Result<Poa, LinkError> {
        self.orb.root_poa().map_err(backend)
    }

    /// The components bound in the naming service, by path
    /// (`host.host_cxt/Name0.rtc`).
    fn components(&self) -> Result<Vec<(String, ObjectRef)>, LinkError> {
        let root = self
            .orb
            .string_to_object(&self.naming)
            .map_err(|e| {
                LinkError::new(
                    ErrorCode::NotFound,
                    format!("no naming service at {}: {e}", self.naming),
                )
            })?
            .ok_or_else(|| LinkError::new(ErrorCode::NotFound, "the naming service is nil"))?;
        let mut out = Vec::new();
        walk(&NamingContext::unchecked_narrow(root), "", 0, &mut out)?;
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }

    fn component(&self, path: &str) -> Result<ObjectRef, LinkError> {
        self.components()?
            .into_iter()
            .find(|(p, _)| p == path)
            .map(|(_, o)| o)
            .ok_or_else(|| LinkError::new(ErrorCode::NotFound, format!("no component {path}")))
    }

    fn profile(rtc: &ObjectRef) -> Result<(String, String, Vec<PortInfo>), LinkError> {
        let (p, _) = invoke(
            rtc,
            "get_component_profile",
            Vec::new(),
            Some(&RTC.component_profile),
        )?;
        let ports = match member(&p, 6) {
            Value::List(ports) => ports
                .iter()
                .map(|pp| PortInfo {
                    name: text(member(pp, 0)),
                    port_ref: objref(member(pp, 2)),
                    properties: nv_strings(member(pp, 5)),
                })
                .collect(),
            _ => Vec::new(),
        };
        Ok((text(member(&p, 0)), text(member(&p, 1)), ports))
    }

    fn state(rtc: &ObjectRef) -> Result<String, LinkError> {
        let (ecs, _) = invoke(
            rtc,
            "get_owned_contexts",
            Vec::new(),
            Some(&RTC.execution_context_list),
        )?;
        let Some(ec) = objref(member(&ecs, 0)) else {
            return Ok("CREATED".into());
        };
        let (state, _) = invoke(
            &ec,
            "get_component_state",
            vec![(
                RTC.lightweight.clone(),
                Value::Objref(Some(rtc.clone())),
                false,
            )],
            Some(&RTC.life_cycle_state),
        )?;
        Ok(match state {
            Value::Enum(i) => STATES.get(i as usize).copied().unwrap_or("ERROR"),
            _ => "ERROR",
        }
        .into())
    }

    fn configuration(rtc: &ObjectRef) -> Result<ObjectRef, LinkError> {
        let (c, _) = invoke(
            rtc,
            "get_configuration",
            Vec::new(),
            Some(&RTC.configuration),
        )?;
        objref(&c).ok_or_else(|| LinkError::new(ErrorCode::NotFound, "no configuration"))
    }

    fn active_set(config: &ObjectRef) -> Result<Value, LinkError> {
        Ok(invoke(
            config,
            "get_active_configuration_set",
            Vec::new(),
            Some(&RTC.configuration_set),
        )?
        .0)
    }

    /// `path:port` as the component and its port (the port by its full
    /// name `Name0.out` or its own `out`).
    fn port(&self, endpoint: &str) -> Result<(String, PortInfo), LinkError> {
        let (path, port) = endpoint.rsplit_once(':').ok_or_else(|| {
            LinkError::new(
                ErrorCode::BadRequest,
                format!("{endpoint}: an OpenRTM port is component:port"),
            )
        })?;
        let rtc = self.component(path)?;
        let (_, _, ports) = Self::profile(&rtc)?;
        let info = ports
            .into_iter()
            .find(|p| p.name == port || p.name.rsplit_once('.').is_some_and(|(_, n)| n == port))
            .ok_or_else(|| LinkError::new(ErrorCode::NotFound, format!("no port {endpoint}")))?;
        Ok((path.to_string(), info))
    }

    /// Makes a connector on `port` with `properties`; the profile the
    /// component returns.
    fn connect(
        &self,
        port: &PortInfo,
        properties: Value,
    ) -> Result<(ObjectRef, String, BTreeMap<String, String>), LinkError> {
        let port_ref = port
            .port_ref
            .clone()
            .ok_or_else(|| LinkError::new(ErrorCode::NotFound, "the port has no reference"))?;
        let profile = Value::List(vec![
            Value::String(CONNECTOR_NAME.into()),
            Value::String(String::new()),
            Value::List(vec![Value::Objref(Some(port_ref.clone()))]),
            properties,
        ]);
        let (rc, inouts) = invoke(
            &port_ref,
            "connect",
            vec![(RTC.connector_profile.clone(), profile, true)],
            Some(&RTC.return_code),
        )?;
        if !matches!(rc, Value::Enum(0)) {
            let name = match rc {
                Value::Enum(i) => RTC.return_code.member_name(i).unwrap_or("?").to_string(),
                _ => "?".into(),
            };
            return Err(backend(format!(
                "{} refused the connection: {name}",
                port.name
            )));
        }
        let back = inouts.into_iter().next().unwrap_or(Value::Void);
        Ok((
            port_ref,
            text(member(&back, 1)),
            nv_strings(member(&back, 3)),
        ))
    }

    fn data_properties(port: &PortInfo, flow: &str) -> Vec<(&'static str, String)> {
        let mut p = vec![
            ("dataport.interface_type", "corba_cdr".to_string()),
            ("dataport.dataflow_type", "push".to_string()),
            ("dataport.subscription_type", flow.to_string()),
            ("dataport.serializer.cdr.endian", "little".to_string()),
        ];
        if let Some(t) = port.data_type() {
            p.push(("dataport.data_type", t));
        }
        p
    }

    fn writer(&self, endpoint: &str) -> Result<Arc<Writer>, LinkError> {
        if let Some(w) = self.writers.lock().unwrap().get(endpoint) {
            return Ok(w.clone());
        }
        let (_, port) = self.port(endpoint)?;
        if port.kind() != "DataInPort" {
            return Err(LinkError::new(
                ErrorCode::UnsupportedEndpoint,
                format!("{endpoint} is not a data in port"),
            ));
        }
        let ty = port.data_type().unwrap_or_default();
        let tc = idl::data_type(&ty).ok_or_else(|| {
            LinkError::new(
                ErrorCode::TypeNotFound,
                format!("the agent does not know {ty}"),
            )
        })?;
        let (port_ref, connector_id, props) =
            self.connect(&port, nv_list(&Self::data_properties(&port, "flush"), &[]))?;
        let connection = Connection {
            orb: self.orb.clone(),
            port_ref,
            connector_id,
            servant: None,
        };
        let ior = props.get("dataport.corba_cdr.inport_ior").ok_or_else(|| {
            backend(format!(
                "{endpoint} gave no inport_ior: is it a corba_cdr port?"
            ))
        })?;
        let target = self
            .orb
            .string_to_object(ior)
            .map_err(backend)?
            .ok_or_else(|| backend("a nil inport"))?;
        let w = Arc::new(Writer {
            target,
            tc,
            _connection: connection,
        });
        self.writers
            .lock()
            .unwrap()
            .insert(endpoint.to_string(), w.clone());
        Ok(w)
    }
}

fn walk(
    context: &NamingContext,
    prefix: &str,
    depth: usize,
    out: &mut Vec<(String, ObjectRef)>,
) -> Result<(), LinkError> {
    if depth > MAX_DEPTH {
        return Ok(());
    }
    let (bindings, iterator) = context.list(1000).map_err(|e| {
        LinkError::new(
            ErrorCode::NotFound,
            format!("cannot list the naming service: {e:?}"),
        )
    })?;
    if let Some(it) = iterator {
        let _ = it.destroy();
    }
    for b in bindings {
        let Some(c) = b.binding_name.last() else {
            continue;
        };
        let label = if c.kind.is_empty() {
            c.id.clone()
        } else {
            format!("{}.{}", c.id, c.kind)
        };
        let path = if prefix.is_empty() {
            label
        } else {
            format!("{prefix}/{label}")
        };
        let name = [NameComponent::new(c.id.clone(), c.kind.clone())];
        let Ok(Some(obj)) = context.resolve(&name) else {
            continue;
        };
        match b.binding_type {
            BindingType::Context => {
                walk(&NamingContext::unchecked_narrow(obj), &path, depth + 1, out)?
            }
            BindingType::Object if c.kind == "rtc" => out.push((path, obj)),
            BindingType::Object => {}
        }
    }
    Ok(())
}

impl Rtm for CorbaRtm {
    fn graph(&self) -> Result<RtmGraph, LinkError> {
        let mut components = Vec::new();
        for (path, rtc) in self.components()? {
            // A stale binding of a component that is gone.
            let Ok((name, type_name, ports)) = Self::profile(&rtc) else {
                continue;
            };
            let state = Self::state(&rtc).unwrap_or_else(|_| "ERROR".into());
            let configuration = Self::configuration(&rtc)
                .and_then(|c| Self::active_set(&c))
                .map(|set| nv_strings(member(&set, 2)))
                .unwrap_or_default();
            components.push(RtmComponent {
                path,
                name,
                type_name,
                state,
                ports: ports
                    .iter()
                    .map(|p| RtmPort {
                        name: p.name.clone(),
                        kind: p.kind(),
                        ty: p.data_type(),
                    })
                    .collect(),
                configuration,
            });
        }
        Ok(RtmGraph { components })
    }

    fn subscribe(&self, endpoint: &str, summary: Option<bool>) -> Result<Subscription, LinkError> {
        let (_, port) = self.port(endpoint)?;
        if port.kind() != "DataOutPort" {
            return Err(LinkError::new(
                ErrorCode::UnsupportedEndpoint,
                format!("{endpoint} is not a data out port"),
            ));
        }
        let ty = port.data_type().unwrap_or_default();
        let tc = if summary == Some(true) {
            None
        } else {
            idl::data_type(&ty)
        };
        let (tx, rx) = mpsc::channel(64);
        let servant: Arc<dyn rustorb_core::Servant> = Arc::new(DynamicServant(InPort {
            tc,
            big: false,
            samples: tx,
        }));
        let poa = self.poa()?;
        let oid = poa
            .activate_object(servant)
            .map_err(|e| backend(format!("{e:?}")))?;
        let ours = poa
            .id_to_reference(&oid)
            .map_err(|e| backend(format!("{e:?}")))?;
        let ior = self.orb.object_to_string(Some(&ours)).map_err(backend)?;
        let mut props = Self::data_properties(&port, "new");
        props.push(("dataport.corba_cdr.inport_ior", ior));
        let made = self.connect(
            &port,
            nv_list(&props, &[("dataport.corba_cdr.inport_ref", ours)]),
        );
        let (port_ref, connector_id, _) = match made {
            Ok(m) => m,
            Err(e) => {
                let _ = poa.deactivate_object(&oid);
                return Err(e);
            }
        };
        Ok(Subscription {
            ty,
            samples: rx,
            guard: Box::new(Connection {
                orb: self.orb.clone(),
                port_ref,
                connector_id,
                servant: Some(oid),
            }),
        })
    }

    fn publish(&self, endpoint: &str, value: &Json) -> Result<(), LinkError> {
        let w = self.writer(endpoint)?;
        let v = value::from_json(&w.tc, value, "value")?;
        let bytes = value::encode(&w.tc, &v)?;
        let r = invoke(
            &w.target,
            "put",
            vec![(RTC.cdr_data.clone(), Value::Octets(bytes.into()), false)],
            Some(&RTC.port_status),
        );
        match r {
            Ok((Value::Enum(0), _)) => Ok(()),
            Ok((Value::Enum(i), _)) => Err(backend(format!(
                "{endpoint}: {}",
                RTC.port_status.member_name(i).unwrap_or("?")
            ))),
            Ok(_) => Ok(()),
            Err(e) => {
                // The connector may be gone: make it again next time.
                self.writers.lock().unwrap().remove(endpoint);
                Err(e)
            }
        }
    }

    fn get_config(
        &self,
        component: &str,
        names: &[String],
    ) -> Result<BTreeMap<String, Json>, LinkError> {
        let config = Self::configuration(&self.component(component)?)?;
        let values = nv_strings(member(&Self::active_set(&config)?, 2));
        Ok(names
            .iter()
            .map(|n| {
                (
                    n.clone(),
                    values
                        .get(n)
                        .map(|v| Json::String(v.clone()))
                        .unwrap_or(Json::Null),
                )
            })
            .collect())
    }

    fn set_config(
        &self,
        component: &str,
        values: &BTreeMap<String, Json>,
    ) -> Result<BTreeMap<String, Option<String>>, LinkError> {
        let config = Self::configuration(&self.component(component)?)?;
        let set = Self::active_set(&config)?;
        let id = text(member(&set, 0));
        let mut current = nv_strings(member(&set, 2));
        let mut results = BTreeMap::new();
        for (k, v) in values {
            if current.contains_key(k) {
                let s = match v {
                    Json::String(s) => s.clone(),
                    other => other.to_string(),
                };
                current.insert(k.clone(), s);
                results.insert(k.clone(), None);
            } else {
                results.insert(k.clone(), Some(format!("{component} has no parameter {k}")));
            }
        }
        let pairs: Vec<(&str, String)> = current
            .iter()
            .map(|(k, v)| (k.as_str(), v.clone()))
            .collect();
        let new_set = Value::List(vec![
            Value::String(id.clone()),
            member(&set, 1).clone(),
            nv_list(&pairs, &[]),
        ]);
        let (ok, _) = invoke(
            &config,
            "set_configuration_set_values",
            vec![(RTC.configuration_set.clone(), new_set, false)],
            Some(&RTC.boolean),
        )?;
        let (activated, _) = invoke(
            &config,
            "activate_configuration_set",
            vec![(TypeCode::string(0), Value::String(id), false)],
            Some(&RTC.boolean),
        )?;
        if !matches!(ok, Value::Bool(true)) || !matches!(activated, Value::Bool(true)) {
            for r in results.values_mut() {
                if r.is_none() {
                    *r = Some("the component refused the configuration".into());
                }
            }
        }
        Ok(results)
    }
}
