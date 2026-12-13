use launcher_contracts::*;
use std::sync::Arc;
#[tokio::test]
async fn missing_installation_and_missing_venv_are_reported() {
    let (_tx, cancel) = tokio::sync::watch::channel(false);
    let ctx = Context {
        cancel,
        output: Arc::new(|_| {}),
    };
    let root = std::env::temp_dir().join(format!("environment-empty-{}", std::process::id()));
    assert!(environment::inspect(&root, &ctx).await.is_err());
    assert!(environment::manifests(&root, false, &ctx).await.is_err());
    assert!(!root.exists());
}
