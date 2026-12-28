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
    fn agent_fetch(url: &str) needs Net -> String {
        // Demo stub: real impl would use the audited HTTP stack.
        format!("<fetched {url}>")
    }
}

needs! {
    fn agent_run(cmd: &str) needs Exec -> String {
        format!("<ran {cmd}>")
    }
}

/// Destructive: needs Fs AND consumes a one-shot confirmation.
fn agent_delete(path: &str, _fs: Fs, confirm: Confirm) -> String {
    confirm.spend(); // one approval = one deletion, token cannot replay
    format!("<deleted {path}>")
}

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
    // (agent_fetch / agent_run are unreachable here without tokens —
    //  that is the point; see compile_fail/missing_fs.)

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
