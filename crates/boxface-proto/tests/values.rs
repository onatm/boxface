//! Checked values: what the guest agent accepts from a message, and what it refuses.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests may fail by panicking.

use boxface_proto::{
    Argv, CommandName, GuestPath, InvalidValue, Port, ProcessName, TerminalName, Variable, v1,
};

#[test]
fn valid_values_are_accepted() {
    let path = GuestPath::try_from("/workspace/src/main.rs").unwrap();
    assert_eq!(path.as_path().to_str(), Some("/workspace/src/main.rs"));

    let argv = Argv::try_from(vec!["cargo".to_owned(), "test".to_owned()]).unwrap();
    assert_eq!(
        (argv.program(), argv.args()),
        ("cargo", &["test".to_owned()][..])
    );

    let var = Variable::try_from(v1::Variable {
        name: "RUST_LOG".into(),
        value: "debug".into(),
    })
    .unwrap();
    assert_eq!((var.name(), var.value()), ("RUST_LOG", "debug"));

    assert_eq!(Port::try_from(8080).unwrap().get(), 8080);
    assert_eq!(
        ProcessName::try_from("dev-server_1.0".to_owned())
            .unwrap()
            .as_str(),
        "dev-server_1.0"
    );
}

#[test]
fn invalid_values_are_refused() {
    assert!(matches!(
        GuestPath::try_from("src/main.rs"),
        Err(InvalidValue::RelativePath(_))
    ));
    assert!(matches!(
        GuestPath::try_from("/a\0b"),
        Err(InvalidValue::Nul(_))
    ));
    assert!(matches!(
        Argv::try_from(Vec::new()),
        Err(InvalidValue::EmptyArgv)
    ));
    for name in ["", "A=B"] {
        let var = v1::Variable {
            name: name.into(),
            value: "x".into(),
        };
        assert!(matches!(
            Variable::try_from(var),
            Err(InvalidValue::VariableName(_))
        ));
    }
    for port in [0, 65536] {
        assert!(matches!(Port::try_from(port), Err(InvalidValue::Port(_))));
    }
    for name in ["", "has space", "../up", &"x".repeat(65)] {
        assert!(matches!(
            ProcessName::try_from(name.to_owned()),
            Err(InvalidValue::ProcessName(_))
        ));
    }
}

#[test]
fn an_invalid_value_is_an_invalid_argument() {
    let status = tonic::Status::from(InvalidValue::EmptyArgv);
    assert_eq!(status.code(), tonic::Code::InvalidArgument);
}

#[test]
fn a_variable_value_never_reaches_a_log() {
    let wire = v1::Variable {
        name: "TOKEN".into(),
        value: "s3cret".into(),
    };
    let start = v1::ExecStart {
        env: vec![wire.clone()],
        ..Default::default()
    };
    let checked = Variable::try_from(wire).unwrap();
    for shown in [format!("{start:?}"), format!("{checked:?}")] {
        assert!(shown.contains("TOKEN"), "{shown}");
        assert!(!shown.contains("s3cret"), "{shown}");
    }
}

#[test]
fn paths_and_names_are_parsed() {
    let path: GuestPath = "/workspace".parse().unwrap();
    assert_eq!(path.as_path().to_str(), Some("/workspace"));
    assert!("workspace".parse::<GuestPath>().is_err());
    assert!("main".parse::<TerminalName>().is_ok());
    assert!("".parse::<TerminalName>().is_err());
    assert!("git".parse::<CommandName>().is_ok());
    assert!("".parse::<CommandName>().is_err());
}
