use super::*;

#[test]
fn every_class_round_trips_through_its_wire_value() {
    for class in RowClass::ALL {
        assert_eq!(RowClass::from_bytes(class.as_str().as_bytes()), Some(class));
    }
}

#[test]
fn wire_values_are_frozen() {
    let wire: [&str; 7] = RowClass::ALL.map(RowClass::as_str);
    assert_eq!(
        wire,
        [
            "boot-app",
            "boot-service",
            "app",
            "net-client-app",
            "demand-engine",
            "browser-engine",
            "engine-activator-service",
        ]
    );
}

#[test]
fn near_misses_and_role_values_are_no_class() {
    for raw in [
        &b""[..],
        b"App",
        b"app\0",
        b"app ",
        b" app",
        b"boot_app",
        b"boot-ap",
        b"demand-engines",
        b"app-launcher",
        b"engine-activator",
        b"desktop",
    ] {
        assert_eq!(RowClass::from_bytes(raw), None, "{raw:?}");
    }
}
