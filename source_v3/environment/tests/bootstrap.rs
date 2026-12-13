use launcher_contracts::*;
use std::sync::{Arc, Mutex};

#[test]
#[ignore = "Downloads both pinned official distributions; process-local environment only"]
fn installs_missing_python_and_git_without_global_registration() {
    let root = tempfile::tempdir().unwrap();
    // Windows environment changes are restricted to this isolated integration test process.
    unsafe {
        std::env::set_var(
            "PATH",
            std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32"),
        );
        std::env::set_var("ProgramFiles", root.path().join("no-system-tools"));
        std::env::set_var("LOCALAPPDATA", root.path());
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        assert!(platform::git_path().is_none());
        let (_tx, cancel) = tokio::sync::watch::channel(false);
        let events = Arc::new(Mutex::new(Vec::new()));
        let capture = events.clone();
        let ctx = Context {
            cancel,
            output: Arc::new(move |event| {
                println!("{event:?}");
                capture.lock().unwrap().push(event);
            }),
        };
        assert!(environment::components::ensure(&ctx, false, true).await.is_err());
        assert!(events.lock().unwrap().iter().any(|e| matches!(e, Event::Missing(names,true) if names.contains("Python") && names.contains("Git"))));
        let base = environment::components::ensure(&ctx, true, true).await.unwrap();
        assert!(base.starts_with(root.path()));
        assert!(platform::git_path().unwrap().starts_with(root.path()));
        let version = platform::run(platform::git_path().unwrap(), &["--version"], root.path(), &ctx,
            std::time::Duration::from_secs(30)).await.unwrap();
        assert!(version.contains("windows"));
        platform::init_git(root.path(), &ctx).await.unwrap();
        platform::git(root.path(), &["remote", "add", "origin", environment::ORIGIN], &ctx).await.unwrap();
        let remote = platform::git(root.path(), &["ls-remote", "--exit-code", "origin", "HEAD"], &ctx).await.unwrap();
        assert!(remote.ends_with("HEAD"));
        platform::run(base, &["-I", "-m", "venv", "venv"], root.path(), &ctx, std::time::Duration::from_secs(90)).await.unwrap();
        platform::run(platform::python(root.path()), &["-I", "-m", "pip", "--version"], root.path(), &ctx, std::time::Duration::from_secs(30)).await.unwrap();
    });
}
