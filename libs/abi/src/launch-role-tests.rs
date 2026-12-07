use super::*;

#[test]
fn every_role_round_trips_through_its_wire_value() {
    for role in LaunchRole::ALL {
        assert_eq!(LaunchRole::from_bytes(role.as_str().as_bytes()), Some(role));
    }
}

#[test]
fn wire_values_are_frozen() {
    let wire: [&str; 4] = LaunchRole::ALL.map(LaunchRole::as_str);
    assert_eq!(
        wire,
        [
            "app-launcher",
            "shell-host",
            "guest-launcher",
            "engine-activator"
        ]
    );
}

#[test]
fn near_misses_are_no_role() {
    for raw in [
        &b""[..],
        b"App-launcher",
        b"app-launcher\0",
        b"app-launcher ",
        b" app-launcher",
        b"app_launcher",
        b"app-launche",
        b"desktop",
        b"activator",
        b"engine-activator-x",
    ] {
        assert_eq!(LaunchRole::from_bytes(raw), None, "{raw:?}");
    }
}
