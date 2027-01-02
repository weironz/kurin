//! Verify ephemeral one-shot SSH credentials never persist into SQLite
//! `operations.params` and stay redacted in `Debug` output and events.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use kurin_api::EphemeralSshBody;
use kurin_server::{
    BusRegistry, Lifecycle, OpContext, OpExecution, OpRunner, OperationBackend, OperationState,
    Store, SubmitRequest,
};
use serde_json::json;

struct CapturingBackend {
    seen_ssh: Arc<Mutex<Option<EphemeralSshBody>>>,
}

#[async_trait]
impl OperationBackend for CapturingBackend {
    async fn execute(&self, ctx: OpContext) -> OpExecution {
        *self.seen_ssh.lock().unwrap() = ctx.ephemeral_ssh;
        OpExecution {
            state: OperationState::Succeeded,
            error: None,
            result: None,
        }
    }
}

#[tokio::test]
async fn ephemeral_ssh_reaches_backend_but_never_persists_to_sqlite() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = Store::open(dir.path()).expect("store");
    let toml = r#"version = "v1alpha2"
name = "kc-only"
[kubernetes]
version = "1.38.0"
distribution = "kubeadm"
[ssh]
user = "root"
[ssh.auth]
method = "none"
[nodes.cp-1]
address = "10.0.0.11"
role = "control-plane"
"#;
    store.register_cluster("kc-demo", Lifecycle::Active).ok();
    store
        .import_cluster("kc-only", toml, Some("adopt".into()))
        .expect("import");

    let seen_ssh = Arc::new(Mutex::new(None));
    let runner = OpRunner::new(
        store.clone(),
        Arc::new(CapturingBackend {
            seen_ssh: Arc::clone(&seen_ssh),
        }),
        2,
        BusRegistry::new(),
    );

    let secret_pw = "super-secret-ephemeral-password-9876";
    let secret_sudo = "super-secret-become-password-4321";
    let ssh = EphemeralSshBody {
        user: "ops".into(),
        port: 2222,
        method: "password".into(),
        password: Some(secret_pw.into()),
        private_key: None,
        passphrase: None,
        become_password: Some(secret_sudo.into()),
    };
    let dbg = format!("{ssh:?}");
    assert!(!dbg.contains(secret_pw), "Debug leaked password: {dbg}");
    assert!(
        !dbg.contains(secret_sudo),
        "Debug leaked become_password: {dbg}"
    );

    let rec = runner
        .submit(SubmitRequest {
            cluster: "kc-only".into(),
            kind: "precheck".into(),
            params: json!({}),
            actor: "test".into(),
            retry_of: None,
            ephemeral_ssh: Some(ssh.clone()),
        })
        .expect("submit");

    // Wait briefly for the spawned task to invoke the backend.
    for _ in 0..50 {
        if seen_ssh.lock().unwrap().is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(seen_ssh.lock().unwrap().clone(), Some(ssh));

    let persisted = store
        .get_operation(&rec.id)
        .expect("get op")
        .expect("exists");
    assert!(
        !persisted.params.contains(secret_pw),
        "SQLite params leaked password: {}",
        persisted.params
    );
    assert!(
        !persisted.params.contains(secret_sudo),
        "SQLite params leaked become_password: {}",
        persisted.params
    );
}
