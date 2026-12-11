//! The TypeCodes of the parts of OpenRTM-aist's IDL the agent uses
//! (RTC.idl, SDOPackage.idl, DataPort.idl), for DII and DSI without
//! generated code, and of the data types of BasicDataType.idl and
//! ExtendedDataTypes.idl.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use rustorb_core::{TCKind, TypeCode};

fn simple(kind: TCKind) -> TypeCode {
    TypeCode::simple(kind).expect("a simple kind")
}

fn string() -> TypeCode {
    TypeCode::string(0)
}

fn seq(of: &TypeCode) -> TypeCode {
    TypeCode::sequence(of, 0).expect("a sequence")
}

fn alias(id: &str, name: &str, of: &TypeCode) -> TypeCode {
    TypeCode::alias(id, name, of).expect("an alias")
}

fn structure(id: &str, name: &str, members: &[(&str, TypeCode)]) -> TypeCode {
    TypeCode::struct_tc(id, name, members).expect("a struct")
}

fn enumeration(id: &str, name: &str, members: &[&str]) -> TypeCode {
    TypeCode::enum_tc(id, name, members).expect("an enum")
}

fn objref(id: &str, name: &str) -> TypeCode {
    TypeCode::objref(id, name).expect("an interface")
}

/// `RTC::RTObject`.
pub const RTOBJECT: &str = "IDL:omg.org/RTC/RTObject:1.0";
/// `RTC::PortService`.
pub const PORT_SERVICE: &str = "IDL:omg.org/RTC/PortService:1.0";
/// `RTC::ExecutionContext`.
pub const EXECUTION_CONTEXT: &str = "IDL:omg.org/RTC/ExecutionContext:1.0";
/// `SDOPackage::Configuration`.
pub const CONFIGURATION: &str = "IDL:org.omg/SDOPackage/Configuration:1.0";
/// `OpenRTM::InPortCdr`: where data ports push their data.
pub const INPORT_CDR: &str = "IDL:openrtm.aist.go.jp/OpenRTM/InPortCdr:1.0";

/// The TypeCodes of the interfaces' operations.
#[allow(missing_docs)]
#[derive(Debug)]
pub struct Rtc {
    pub nv_list: TypeCode,
    pub port_service: TypeCode,
    pub rtobject: TypeCode,
    pub lightweight: TypeCode,
    pub execution_context_list: TypeCode,
    pub connector_profile: TypeCode,
    pub port_profile: TypeCode,
    pub component_profile: TypeCode,
    pub life_cycle_state: TypeCode,
    pub return_code: TypeCode,
    pub configuration: TypeCode,
    pub configuration_set: TypeCode,
    pub configuration_set_list: TypeCode,
    pub cdr_data: TypeCode,
    pub port_status: TypeCode,
    pub boolean: TypeCode,
    pub unique_identifier: TypeCode,
}

/// `RTC::LifeCycleState`, as the protocol names them.
pub const STATES: [&str; 4] = ["CREATED", "INACTIVE", "ACTIVE", "ERROR"];

/// The TypeCodes, made once.
pub static RTC: LazyLock<Rtc> = LazyLock::new(|| {
    let name_value = structure(
        "IDL:org.omg/SDOPackage/NameValue:1.0",
        "NameValue",
        &[("name", string()), ("value", simple(TCKind::Any))],
    );
    let nv_list = alias(
        "IDL:org.omg/SDOPackage/NVList:1.0",
        "NVList",
        &seq(&name_value),
    );
    let unique_identifier = alias(
        "IDL:org.omg/SDOPackage/UniqueIdentifier:1.0",
        "UniqueIdentifier",
        &string(),
    );
    let port_service = objref(PORT_SERVICE, "PortService");
    let rtobject = objref(RTOBJECT, "RTObject");
    let polarity = enumeration(
        "IDL:omg.org/RTC/PortInterfacePolarity:1.0",
        "PortInterfacePolarity",
        &["PROVIDED", "REQUIRED"],
    );
    let interface_profile = structure(
        "IDL:omg.org/RTC/PortInterfaceProfile:1.0",
        "PortInterfaceProfile",
        &[
            ("instance_name", string()),
            ("type_name", string()),
            ("polarity", polarity),
        ],
    );
    let connector_profile = structure(
        "IDL:omg.org/RTC/ConnectorProfile:1.0",
        "ConnectorProfile",
        &[
            ("name", string()),
            ("connector_id", unique_identifier.clone()),
            (
                "ports",
                alias(
                    "IDL:omg.org/RTC/PortServiceList:1.0",
                    "PortServiceList",
                    &seq(&port_service),
                ),
            ),
            ("properties", nv_list.clone()),
        ],
    );
    let port_profile = structure(
        "IDL:omg.org/RTC/PortProfile:1.0",
        "PortProfile",
        &[
            ("name", string()),
            (
                "interfaces",
                alias(
                    "IDL:omg.org/RTC/PortInterfaceProfileList:1.0",
                    "PortInterfaceProfileList",
                    &seq(&interface_profile),
                ),
            ),
            ("port_ref", port_service.clone()),
            (
                "connector_profiles",
                alias(
                    "IDL:omg.org/RTC/ConnectorProfileList:1.0",
                    "ConnectorProfileList",
                    &seq(&connector_profile),
                ),
            ),
            ("owner", rtobject.clone()),
            ("properties", nv_list.clone()),
        ],
    );
    let component_profile = structure(
        "IDL:omg.org/RTC/ComponentProfile:1.0",
        "ComponentProfile",
        &[
            ("instance_name", string()),
            ("type_name", string()),
            ("description", string()),
            ("version", string()),
            ("vendor", string()),
            ("category", string()),
            (
                "port_profiles",
                alias(
                    "IDL:omg.org/RTC/PortProfileList:1.0",
                    "PortProfileList",
                    &seq(&port_profile),
                ),
            ),
            ("parent", rtobject.clone()),
            ("properties", nv_list.clone()),
        ],
    );
    let configuration_set = structure(
        "IDL:org.omg/SDOPackage/ConfigurationSet:1.0",
        "ConfigurationSet",
        &[
            ("id", string()),
            ("description", string()),
            ("configuration_data", nv_list.clone()),
        ],
    );
    Rtc {
        port_service,
        lightweight: objref(
            "IDL:omg.org/RTC/LightweightRTObject:1.0",
            "LightweightRTObject",
        ),
        execution_context_list: alias(
            "IDL:omg.org/RTC/ExecutionContextList:1.0",
            "ExecutionContextList",
            &seq(&objref(EXECUTION_CONTEXT, "ExecutionContext")),
        ),
        connector_profile,
        port_profile,
        component_profile,
        rtobject,
        life_cycle_state: enumeration(
            "IDL:omg.org/RTC/LifeCycleState:1.0",
            "LifeCycleState",
            &[
                "CREATED_STATE",
                "INACTIVE_STATE",
                "ACTIVE_STATE",
                "ERROR_STATE",
            ],
        ),
        return_code: enumeration(
            "IDL:omg.org/RTC/ReturnCode_t:1.0",
            "ReturnCode_t",
            &[
                "RTC_OK",
                "RTC_ERROR",
                "BAD_PARAMETER",
                "UNSUPPORTED",
                "OUT_OF_RESOURCES",
                "PRECONDITION_NOT_MET",
            ],
        ),
        configuration: objref(CONFIGURATION, "Configuration"),
        configuration_set_list: alias(
            "IDL:org.omg/SDOPackage/ConfigurationSetList:1.0",
            "ConfigurationSetList",
            &seq(&configuration_set),
        ),
        configuration_set,
        cdr_data: alias(
            "IDL:openrtm.aist.go.jp/OpenRTM/CdrData:1.0",
            "CdrData",
            &seq(&simple(TCKind::Octet)),
        ),
        port_status: enumeration(
            "IDL:openrtm.aist.go.jp/OpenRTM/PortStatus:1.0",
            "PortStatus",
            &[
                "PORT_OK",
                "PORT_ERROR",
                "BUFFER_FULL",
                "BUFFER_EMPTY",
                "BUFFER_TIMEOUT",
                "UNKNOWN_ERROR",
            ],
        ),
        boolean: simple(TCKind::Boolean),
        unique_identifier,
        nv_list,
    }
});

/// The data types the agent knows, by repository ID
/// (`IDL:RTC/TimedLong:1.0`).
pub static DATA_TYPES: LazyLock<BTreeMap<String, TypeCode>> = LazyLock::new(|| {
    let mut out = BTreeMap::new();
    let id = |name: &str| format!("IDL:RTC/{name}:1.0");
    let time = structure(
        &id("Time"),
        "Time",
        &[
            ("sec", simple(TCKind::ULong)),
            ("nsec", simple(TCKind::ULong)),
        ],
    );
    let basic: [(&str, TypeCode); 13] = [
        ("State", simple(TCKind::Short)),
        ("Short", simple(TCKind::Short)),
        ("Long", simple(TCKind::Long)),
        ("UShort", simple(TCKind::UShort)),
        ("ULong", simple(TCKind::ULong)),
        ("Float", simple(TCKind::Float)),
        ("Double", simple(TCKind::Double)),
        ("Char", simple(TCKind::Char)),
        ("WChar", simple(TCKind::WChar)),
        ("Boolean", simple(TCKind::Boolean)),
        ("Octet", simple(TCKind::Octet)),
        ("String", string()),
        ("WString", TypeCode::wstring(0)),
    ];
    for (name, tc) in basic {
        let timed = format!("Timed{name}");
        out.insert(
            id(&timed),
            structure(
                &id(&timed),
                &timed,
                &[("tm", time.clone()), ("data", tc.clone())],
            ),
        );
        if name != "State" {
            let timed = format!("Timed{name}Seq");
            out.insert(
                id(&timed),
                structure(
                    &id(&timed),
                    &timed,
                    &[("tm", time.clone()), ("data", seq(&tc))],
                ),
            );
        }
    }
    let double = || simple(TCKind::Double);
    let doubles = |name: &str, fields: &[&str]| {
        structure(
            &id(name),
            name,
            &fields.iter().map(|f| (*f, double())).collect::<Vec<_>>(),
        )
    };
    let point2d = doubles("Point2D", &["x", "y"]);
    let vector2d = doubles("Vector2D", &["x", "y"]);
    let pose2d = structure(
        &id("Pose2D"),
        "Pose2D",
        &[("position", point2d.clone()), ("heading", double())],
    );
    let velocity2d = doubles("Velocity2D", &["vx", "vy", "va"]);
    let point3d = doubles("Point3D", &["x", "y", "z"]);
    let vector3d = doubles("Vector3D", &["x", "y", "z"]);
    let orientation3d = doubles("Orientation3D", &["r", "p", "y"]);
    let pose3d = structure(
        &id("Pose3D"),
        "Pose3D",
        &[
            ("position", point3d.clone()),
            ("orientation", orientation3d.clone()),
        ],
    );
    let velocity3d = doubles("Velocity3D", &["vx", "vy", "vz", "vr", "vp", "va"]);
    for (name, tc) in [
        ("Point2D", point2d),
        ("Vector2D", vector2d),
        ("Pose2D", pose2d),
        ("Velocity2D", velocity2d),
        ("Point3D", point3d),
        ("Vector3D", vector3d),
        ("Orientation3D", orientation3d),
        ("Pose3D", pose3d),
        ("Velocity3D", velocity3d),
    ] {
        let timed = format!("Timed{name}");
        out.insert(
            id(&timed),
            structure(
                &id(&timed),
                &timed,
                &[("tm", time.clone()), ("data", tc.clone())],
            ),
        );
        out.insert(id(name), tc);
    }
    out.insert(id("Time"), time);
    out
});

/// The repository ID of a data port's type, as OpenRTM-aist writes it
/// in `dataport.data_type`: `IDL:RTC/TimedLong:1.0`, or in old versions
/// `TimedLong` or `RTC::TimedLong`.
pub fn repository_id(data_type: &str) -> String {
    if data_type.starts_with("IDL:") {
        return data_type.to_string();
    }
    let path = data_type.replace("::", "/");
    if path.contains('/') {
        format!("IDL:{path}:1.0")
    } else {
        format!("IDL:RTC/{path}:1.0")
    }
}

/// The TypeCode of a data port's type, if the agent knows it.
pub fn data_type(data_type: &str) -> Option<TypeCode> {
    DATA_TYPES.get(&repository_id(data_type)).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_the_basic_and_extended_types_by_any_spelling() {
        for name in [
            "IDL:RTC/TimedLong:1.0",
            "TimedLong",
            "RTC::TimedLong",
            "IDL:RTC/TimedDoubleSeq:1.0",
            "IDL:RTC/TimedPose2D:1.0",
            "IDL:RTC/TimedVelocity2D:1.0",
        ] {
            assert!(data_type(name).is_some(), "{name}");
        }
        assert!(data_type("IDL:Acme/Custom:1.0").is_none());
        let tc = data_type("TimedPose2D").unwrap();
        assert_eq!(tc.member_count().unwrap(), 2);
        // Made once, the interfaces' types are sound.
        assert_eq!(RTC.component_profile.member_count().unwrap(), 9);
    }
}
