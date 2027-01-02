use super::*;

#[test]
fn audit_cli_parses_json_and_strict_flags() {
    let LaunchArgs::Audit(audit) =
        parse_launch_args(["ca", "audit", "--profile", "work", "--json", "--strict"])
            .expect("audit parses")
    else {
        panic!("audit must select audit mode");
    };
    assert_eq!(
        audit.active_profile,
        runtime::ActiveProfile::Named("work".into())
    );
    assert!(audit.json);
    assert!(audit.strict);
}

#[test]
fn audit_cli_defaults_keep_text_and_non_strict() {
    let LaunchArgs::Audit(audit) = parse_launch_args(["ca", "audit"]).expect("audit parses") else {
        panic!("audit must select audit mode");
    };
    assert!(!audit.json);
    assert!(!audit.strict);
}
