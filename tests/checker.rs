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
