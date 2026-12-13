use launcher_contracts::*;
use std::{
    path::Path,
    process::Command,
    sync::{Arc, Mutex},
};
use updates::Updates;
fn git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(["-c", "user.name=Test", "-c", "user.email=test@localhost"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[tokio::test]
async fn separate_release_lines_require_published_tags_and_detached_head() {
    let base = tempfile::tempdir().unwrap();
    let upstream = base.path().join("origin");
    std::fs::create_dir(&upstream).unwrap();
    git(&upstream, &["init", "-b", "main"]);
    for name in ["main.py", "requirements.txt", "comfy/init.py"] {
        let path = upstream.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
    }
    git(&upstream, &["add", "."]);
    git(&upstream, &["commit", "-m", "base"]);
    git(&upstream, &["switch", "-c", "maintenance"]);
    git(&upstream, &["commit", "--allow-empty", "-m", "patch"]);
    git(&upstream, &["tag", "v0.47.5"]);
    git(&upstream, &["switch", "main"]);
    git(&upstream, &["commit", "--allow-empty", "-m", "next"]);
    git(&upstream, &["tag", "-a", "v0.48.2", "-m", "release"]);
    git(base.path(), &["clone", "origin", "client"]);
    let root = base.path().join("client");
    git(&root, &["switch", "-c", "local", "v0.47.5"]);
    git(&root, &["branch", "--set-upstream-to=origin/main"]);
    let (_tx, cancel) = tokio::sync::watch::channel(false);
    let ctx = Context {
        cancel,
        output: Arc::new(|_| {}),
    };
    let old = git(&root, &["rev-parse", "HEAD"]);
    let new = git(&root, &["rev-parse", "origin/main"]);
    let r = Request {
        root: root.clone(),
        revision: format!("{old} {new}"),
        ..Default::default()
    };
    let apply = || Updates.execute("apply", r.clone(), ctx.clone());
    let error = apply().await.unwrap_err();
    assert!(error.contains("История"), "{error}");
    git(&root, &["switch", "--detach", "v0.47.5"]);
    assert_eq!(updates::available(&root, &ctx).await.unwrap().1, new);
    git(&root, &["tag", "v0.47.6"]);
    let error = apply().await.unwrap_err();
    assert!(error.contains("Тег v0.47.6"), "{error}");
    git(&upstream, &["tag", "v0.47.6", "v0.47.5"]);
    assert!(
        Command::new("python")
            .args(["-I", "-m", "venv", "--without-pip", "venv"])
            .current_dir(&root)
            .status()
            .unwrap()
            .success()
    );
    // No pip: the transition must reach dependency installation, then roll back.
    let error = apply().await.unwrap_err();
    assert!(
        error.contains("Рабочая версия восстановлена") && error.contains("pip"),
        "{error}"
    );
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), old);
    assert!(!updates::pending(&root));
}
#[tokio::test]
async fn preview_stale_plan_and_dirty_worktree_preserve_local_content() {
    let base = std::env::temp_dir().join(format!("launcher-preview-{}", std::process::id()));
    std::fs::create_dir(&base).unwrap();
    let upstream = base.join("origin");
    std::fs::create_dir(&upstream).unwrap();
    git(&upstream, &["init", "-b", "main"]);
    std::fs::write(upstream.join("main.py"), "old").unwrap();
    std::fs::write(upstream.join("requirements.txt"), "").unwrap();
    std::fs::create_dir(upstream.join("output")).unwrap();
    std::fs::write(upstream.join("output/_output_images_will_be_put_here"), "").unwrap();
    git(&upstream, &["add", "."]);
    git(&upstream, &["commit", "-m", "old"]);
    let old = git(&upstream, &["rev-parse", "HEAD"]);
    git(&base, &["clone", "origin", "client"]);
    let root = base.join("client");
    std::fs::create_dir(root.join("comfy")).unwrap();
    std::fs::write(upstream.join("main.py"), "new").unwrap();
    git(&upstream, &["commit", "-am", "new"]);
    let new = git(&upstream, &["rev-parse", "HEAD"]);
    let events = Arc::new(Mutex::new(Vec::new()));
    let capture = events.clone();
    let (_tx, cancel) = tokio::sync::watch::channel(false);
    let ctx = Context {
        output: Arc::new(move |e| capture.lock().unwrap().push(e)),
        cancel,
    };
    let mut r = Request {
        root: root.clone(),
        ..Default::default()
    };
    let tracking = git(&root, &["rev-parse", "origin/main"]);
    assert_eq!(
        updates::available(&root, &ctx).await.unwrap(),
        (
            old.clone(),
            new.clone(),
            format!("origin/main · {}", &new[..8])
        )
    );
    assert_eq!(git(&root, &["rev-parse", "origin/main"]), tracking);
    assert!(!root.join(".git/smart-launcher-transaction").exists());
    Updates
        .execute("check", r.clone(), ctx.clone())
        .await
        .unwrap();
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), old);
    assert!(
        events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e,Event::Plan(a,b) if a==&old && b==&new))
    );
    assert!(events.lock().unwrap().iter().any(|e|matches!(e,Event::Versions(current,Some(available)) if current.starts_with("main · ") && current.ends_with(&old[..7]) && available.starts_with("origin/main · "))));
    assert!(
        Updates
            .execute("apply", r.clone(), ctx.clone())
            .await
            .unwrap_err()
            .contains("План")
    );
    r.revision = format!("{old} {new}");
    std::fs::write(root.join("main.py"), "mine").unwrap();
    let marker = root.join("output/_output_images_will_be_put_here");
    std::fs::remove_file(&marker).unwrap();
    let error = Updates
        .execute("apply", r.clone(), ctx.clone())
        .await
        .unwrap_err();
    assert!(
        error.contains("локальные") && error.contains(".M main.py"),
        "{error}"
    );
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), old);
    assert_eq!(
        std::fs::read_to_string(root.join("main.py")).unwrap(),
        "mine"
    );
    std::fs::write(root.join("main.py"), "old").unwrap();
    git(&root, &["add", "-u", "output"]);
    let error = Updates
        .execute("apply", r.clone(), ctx.clone())
        .await
        .unwrap_err();
    assert!(error.contains("D. output/"), "{error}");
    std::fs::write(&marker, "").unwrap();
    git(&root, &["add", "output"]);
    std::fs::remove_file(&marker).unwrap();
    // The test venv lacks pip, so dependency synchronization fails after Git updates.
    assert!(
        Command::new("python")
            .args(["-I", "-m", "venv", "--without-pip", "venv"])
            .current_dir(&root)
            .status()
            .unwrap()
            .success()
    );
    std::fs::write(root.join("venv/original"), "keep").unwrap();
    let error = Updates
        .execute("apply", r.clone(), ctx.clone())
        .await
        .unwrap_err();
    assert!(error.contains("Рабочая версия восстановлена"), "{error}");
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), old);
    assert_eq!(
        std::fs::read_to_string(root.join("venv/original")).unwrap(),
        "keep"
    );
    assert!(!updates::pending(&root));
    git(&upstream, &["tag", "v3.0.0"]);
    r.components.tag = "v3.0.0".into();
    Updates
        .execute("tag-plan", r.clone(), ctx.clone())
        .await
        .unwrap();
    let error = Updates
        .execute("tag-apply", r.clone(), ctx.clone())
        .await
        .unwrap_err();
    assert!(error.contains("Рабочая версия восстановлена"), "{error}");
    assert_eq!(git(&root, &["branch", "--show-current"]), "main");
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), old);
    assert_eq!(std::fs::read(root.join("venv/original")).unwrap(), b"keep");
    let (cancel_tx, cancel) = tokio::sync::watch::channel(false);
    let cancel_ctx = Context {
        cancel,
        output: Arc::new(move |e| {
            if matches!(e,Event::Progress(a) if a.stage=="Создание venv выбранным Python")
            {
                let _ = cancel_tx.send(true);
            }
        }),
    };
    let error = Updates
        .execute("reconfigure", r.clone(), cancel_ctx)
        .await
        .unwrap_err();
    assert!(error.contains("Рабочая версия восстановлена"), "{error}");
    assert_eq!(std::fs::read(root.join("venv/original")).unwrap(), b"keep");
    // A durable journal with HEAD already moved is what a killed launcher leaves.
    git(&root, &["merge", "--ff-only", &new]);
    let tx = root.join(".git/smart-launcher-transaction");
    std::fs::create_dir_all(tx.join("venv")).unwrap();
    std::fs::write(tx.join("revisions"), format!("{old}\n{new}")).unwrap();
    std::fs::write(tx.join("venv/original"), "snapshot").unwrap();
    std::fs::write(root.join("venv/partial"), "bad").unwrap();
    Updates
        .execute("recover", r.clone(), ctx.clone())
        .await
        .unwrap();
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), old);
    assert_eq!(
        std::fs::read_to_string(root.join("venv/original")).unwrap(),
        "snapshot"
    );
    assert!(!root.join("venv/partial").exists());
    git(&root, &["merge", "--ff-only", &new]);
    r.revision = format!("{new} {new}");
    Updates
        .execute("apply", r.clone(), ctx.clone())
        .await
        .unwrap(); // Same revision needs no Python.
    git(&root, &["tag", "v3.2.1"]);
    git(&root, &["switch", "--detach", "v3.2.1"]);
    Updates.execute("version", r, ctx).await.unwrap();
    assert!(
        matches!(events.lock().unwrap().last(),Some(Event::Versions(version,None)) if version=="v3.2.1")
    );
    assert!(!marker.exists());
    // Git objects on Windows can carry the read-only attribute; clean via the temp fixture owner.
    fn cleanup(dir: &Path) {
        for item in std::fs::read_dir(dir).unwrap() {
            let p = item.unwrap().path();
            if p.is_dir() {
                cleanup(&p)
            } else {
                let mut perm = p.metadata().unwrap().permissions();
                perm.set_readonly(false);
                std::fs::set_permissions(&p, perm).unwrap();
                std::fs::remove_file(p).unwrap();
            }
        }
        std::fs::remove_dir(dir).unwrap();
    }
    cleanup(&base);
}
