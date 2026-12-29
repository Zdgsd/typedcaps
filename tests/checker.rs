use std::process::Command;

fn check(fixture: &str) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_typedcaps-check"))
        .arg(format!(
            "{}/tests/fixtures/{fixture}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .output()
        .expect("run checker");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

#[test]
fn good_code_passes() {
    let (ok, out) = check("good.rs");
    assert!(ok, "{out}");
}

#[test]
fn undeclared_fs_caught() {
    let (ok, out) = check("bad_fs.rs");
    assert!(!ok);
    assert!(out.contains("uses Fs"), "{out}");
    assert!(out.contains("sneaky"), "{out}");
}

#[test]
fn transitive_violation_caught() {
    let (ok, out) = check("bad_transitive.rs");
    assert!(!ok);
    assert!(out.contains("undeclared_caller"), "{out}");
    assert!(out.contains("transitively needs Fs"), "{out}");
    // middle/top declare via token param: not flagged
    assert!(!out.contains("fn `middle`"), "{out}");
    assert!(!out.contains("fn `top`"), "{out}");
}

#[test]
fn use_aliases_caught() {
    let (ok, out) = check("bad_alias.rs");
    assert!(!ok);
    assert!(
        out.contains("sneaky_alias") && out.contains("uses Fs"),
        "{out}"
    );
    assert!(
        out.contains("sneaky_sock") && out.contains("uses Net"),
        "{out}"
    );
}

#[test]
fn tricky_literals_and_lookalikes_pass() {
    let (ok, out) = check("good_tricky.rs");
    assert!(ok, "{out}");
}

#[test]
fn net_exec_env_clock_caught() {
    let (ok, out) = check("bad_net_exec_env.rs");
    assert!(!ok);
    for cap in ["Net", "Exec", "Env", "Clock"] {
        assert!(out.contains(&format!("uses {cap}")), "{cap}: {out}");
    }
}

#[test]
fn qualified_names_do_not_collide() {
    let (ok, out) = check("good_qualified.rs");
    assert!(ok, "{out}");
}

#[test]
fn qualified_dirty_callee_caught() {
    let (ok, out) = check("bad_qualified.rs");
    assert!(!ok);
    assert!(out.contains("uses_dirty"), "{out}");
    assert!(out.contains("dirty::load"), "{out}");
    assert!(!out.contains("fn `uses_clean`"), "{out}");
}

#[test]
fn use_import_forms_caught() {
    let (ok, out) = check("bad_use_imports.rs");
    assert!(!ok, "{out}");
    assert!(
        out.contains("grouped_rename") && out.contains("uses Fs"),
        "{out}"
    );
    assert!(
        out.contains("plain_leaf") && out.contains("uses Fs"),
        "{out}"
    );
    assert!(
        out.contains("glob_env") && out.contains("uses Env"),
        "{out}"
    );
    assert!(!out.contains("fn `method_lookalike`"), "{out}");
}

#[test]
fn macro_rules_body_propagates_to_caller() {
    let (ok, out) = check("bad_macro.rs");
    assert!(!ok, "{out}");
    assert!(out.contains("macro_caller"), "{out}");
    assert!(out.contains("transitively needs Fs"), "{out}");
    assert!(out.contains("sneak!"), "{out}");
    assert!(!out.contains("fn `macro_declared`"), "{out}");
}

#[test]
fn compile_time_reads_caught() {
    let (ok, out) = check("bad_include.rs");
    assert!(!ok, "{out}");
    assert!(
        out.contains("reads_at_compile_time") && out.contains("uses Fs"),
        "{out}"
    );
    assert!(
        out.contains("env_at_compile_time") && out.contains("uses Env"),
        "{out}"
    );
}

#[test]
fn strict_mode_declarations_pass() {
    let (ok, out) = check("good_strict.rs");
    assert!(ok, "{out}");
}

fn check_args(args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_typedcaps-check"))
        .args(args)
        .output()
        .expect("run checker");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

#[test]
fn seatbelt_flag_requires_forbid_unsafe_and_strict_mint() {
    let fixture = format!("{}/tests/fixtures/good.rs", env!("CARGO_MANIFEST_DIR"));
    let (ok, out) = check_args(&["--seatbelt", &fixture]);
    assert!(!ok, "{out}");
    assert!(out.contains("forbid(unsafe_code)"), "{out}");
}

#[test]
fn json_output_is_machine_readable() {
    let fixture = format!("{}/tests/fixtures/bad_fs.rs", env!("CARGO_MANIFEST_DIR"));
    let (ok, out) = check_args(&["--json", &fixture]);
    assert!(!ok, "{out}");
    assert!(out.starts_with("{\"diagnostics\":[{"), "{out}");
    assert!(out.contains("\"level\":\"error\""), "{out}");
    assert!(out.contains("\"errors\":1"), "{out}");
}

#[test]
fn unexercised_cap_warns_but_passes() {
    // Mutation survivor (issue #3): a cap on a no-caller stub is
    // enforced by neither layer. The checker must at least warn.
    let (ok, out) = check("stub_caps.rs");
    assert!(ok, "warning only, not error: {out}");
    assert!(
        out.contains("stub_fetch") && out.contains("never exercises Net"),
        "{out}"
    );
    // exercised directly / through a callee: no warning
    assert!(!out.contains("fn `real_read`"), "{out}");
    assert!(!out.contains("fn `forwarding_read`"), "{out}");
}

#[test]
fn unknown_flag_rejected() {
    let fixture = format!("{}/tests/fixtures/good.rs", env!("CARGO_MANIFEST_DIR"));
    let (ok, _out) = check_args(&["--bogus", &fixture]);
    assert!(!ok);
}
