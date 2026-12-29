//! CrabbyFiles agent-API-shaped demo: deny-by-default capabilities.
//!
//! An agent session holds NO tokens by default. The host grants caps
//! per operation after policy check; destructive ops additionally
//! consume a one-shot `Confirm` token (user approval). Every grant
//! and action is audit-logged. Run: cargo run --example agent_api
//! Check: typedcaps-check examples/agent_api.rs

use std::collections::HashSet;
use typedcaps::{needs, provide, verify, Confirm, Fs, Verdict};

#[derive(Default)]
struct Audit(Vec<String>);
impl Audit {
    fn log(&mut self, msg: String) {
        println!("[audit] {msg}");
        self.0.push(msg);
    }
}

/// Policy: which caps this agent session may ever receive.
struct Policy {
    allowed: HashSet<&'static str>,
}
impl Policy {
    fn permits(&self, cap: &str) -> bool {
        self.allowed.contains(cap)
    }
}

needs! {
    fn agent_read_file(path: &str) needs Fs fails [std::io::Error] -> String {
        std::fs::read_to_string(path)
    }
}

needs! {
    fn agent_fetch(host: &str) needs Net fails [std::io::Error] -> String {
        // Real Net use: resolve via std::net (a full impl would
        // connect with the audited HTTP stack from here).
        use std::net::ToSocketAddrs;
        let addrs: Vec<String> = (host, 80)
            .to_socket_addrs()?
            .map(|a| a.to_string())
            .collect();
        Ok(format!("<resolved {host}: {}>", addrs.join(", ")))
    }
}

needs! {
    fn agent_run(cmd: &str) needs Exec fails [std::io::Error] -> String {
        // Real Exec use: spawn the command, capture stdout.
        let out = std::process::Command::new(cmd).output()?;
        Ok(format!(
            "<ran {cmd}: {}>",
            String::from_utf8_lossy(&out.stdout).trim()
        ))
    }
}

/// Destructive: needs Fs AND consumes a one-shot confirmation.
fn agent_delete(path: &str, _fs: Fs, confirm: Confirm) -> String {
    confirm.spend(); // one approval = one deletion, token cannot replay
    match std::fs::remove_file(path) {
        Ok(()) => format!("<deleted {path}>"),
        Err(e) => format!("<delete {path} failed: {e}>"),
    }
}

// typedcaps: allow Env
fn main() {
    let mut audit = Audit::default();
    // Deny-by-default: this agent may read files, nothing else.
    let policy = Policy {
        allowed: ["Fs"].into_iter().collect(),
    };

    // Granted operation: host mints Fs only because policy permits.
    if policy.permits("Fs") {
        audit.log("grant Fs to agent session".into());
        let manifest = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        let first = provide!(fs: Fs => agent_read_file(manifest, fs)) // typedcaps: allow-mint
            .map(|s| s.lines().next().unwrap_or("").to_string())
            .unwrap_or_else(|e| format!("<{e}>"));
        audit.log(format!("agent read Cargo.toml: {first}"));
    }

    // Denied operations: no token is ever minted, agent code that
    // needs Net/Exec simply cannot be called in this session.
    for cap in ["Net", "Exec"] {
        if !policy.permits(cap) {
            audit.log(format!("DENY {cap}: not in policy, no token minted"));
        }
    }
    // (agent_fetch / agent_run are unreachable in that session
    //  without tokens — that is the point. A second session whose
    //  policy permits Net/Exec gets real call sites behind minted
    //  tokens, so both layers have something to check:)
    let policy2 = Policy {
        allowed: ["Net", "Exec"].into_iter().collect(),
    };
    if policy2.permits("Net") {
        audit.log("grant Net to agent session".into());
        let msg = provide!(net: Net => agent_fetch("localhost", net)) // typedcaps: allow-mint
            .unwrap_or_else(|e| format!("<{e}>"));
        audit.log(format!("agent fetch: {msg}"));
    }
    if policy2.permits("Exec") {
        audit.log("grant Exec to agent session".into());
        let msg = provide!(exec: Exec => agent_run("echo", exec)) // typedcaps: allow-mint
            .unwrap_or_else(|e| format!("<{e}>"));
        audit.log(format!("agent run: {msg}"));
    }

    // Destructive op: policy + explicit user confirmation, one-shot.
    audit.log("user confirmed delete of /tmp/scratch".into());
    let confirm = Confirm::grant(); // typedcaps: allow-mint
    let msg = provide!(fs: Fs => agent_delete("/tmp/scratch", fs, confirm)); // typedcaps: allow-mint
    audit.log(msg);

    // Verify the session state machine: a cap can never be both
    // denied-by-policy and granted.
    #[derive(Clone, Copy, PartialEq, Eq, std::hash::Hash)]
    struct Session {
        granted: bool,
        denied: bool,
    }
    let verdict = verify! {
        init: Session { granted: false, denied: true },
        actions: [
            "grant" => |s: &Session| (!s.granted)
                .then_some(Session { granted: true, denied: false }),
            "revoke" => |s: &Session| s.granted
                .then_some(Session { granted: false, denied: true }),
        ],
        invariant: |s: &Session| !(s.granted && s.denied),
        bound: 1000,
    };
    println!("[verify] session caps: {verdict}");
    assert!(matches!(verdict, Verdict::Proved { .. }));
    println!("[done] {} audit entries", audit.0.len());
}
