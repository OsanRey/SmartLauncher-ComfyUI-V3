use launcher_contracts::*;
use platform::*;
use std::{path::Path, sync::Arc, time::Duration};
fn ctx() -> (tokio::sync::watch::Sender<bool>, Context) {
    let (tx, cancel) = tokio::sync::watch::channel(false);
    (
        tx,
        Context {
            cancel,
            output: Arc::new(|_| {}),
        },
    )
}
#[test]
fn settings_round_trip_and_corruption() {
    let dir = std::env::temp_dir().join(format!("launcher-settings-test-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    assert_eq!(Settings::load(&dir).unwrap().port, 8188);
    let s = Settings {
        port: 9123,
        lan: true,
        auto_browser: true,
        auto_check: false,
        args: vec!["spaced value".into()],
        ..Default::default()
    };
    s.save(&dir).unwrap();
    s.save(&dir).unwrap();
    assert!(
        !std::fs::read_to_string(dir.join("settings.json"))
            .unwrap()
            .contains("spaced value")
    );
    let loaded = Settings::load(&dir).unwrap();
    assert_eq!(loaded.port, s.port);
    assert!(loaded.lan && loaded.auto_browser && !loaded.auto_check);
    assert_eq!(loaded.args, s.args);
    std::fs::write(
        dir.join("settings.json"),
        r#"{"args":["--enable-manager"]}"#,
    )
    .unwrap();
    assert!(Settings::load(&dir).unwrap().manager_enabled);
    assert!(Settings::load(&dir).unwrap().auto_check);
    std::fs::write(
        dir.join("settings.json"),
        r#"{"args":["--enable-manager"],"manager_enabled":false}"#,
    )
    .unwrap();
    assert!(!Settings::load(&dir).unwrap().manager_enabled);
    std::fs::write(dir.join("settings.json"), "{").unwrap();
    assert!(Settings::load(&dir).is_err());
    std::fs::remove_file(dir.join("settings.json")).unwrap();
    std::fs::remove_dir(dir).unwrap();
}
#[tokio::test]
async fn nested_invalid_git_never_uses_parent_and_origin_rewrites_are_rejected() {
    let dir = std::env::temp_dir().join(format!("launcher-git-boundary-{}", std::process::id()));
    let parent = dir.join("parent");
    let nested = parent.join("fixture");
    std::fs::create_dir_all(nested.join(".git")).unwrap();
    let (_tx, context) = ctx();
    init_git(&parent, &context).await.unwrap();
    assert!(
        git(&nested, &["rev-parse", "--show-toplevel"], &context)
            .await
            .is_err()
    );
    assert!(installation_lock(&nested).is_err());
    assert!(!parent.join(".git/smart-launcher-operation.lock").exists());
    std::fs::remove_dir(nested.join(".git")).unwrap();
    init_git(&nested, &context).await.unwrap();
    let mut config = std::fs::OpenOptions::new()
        .append(true)
        .open(nested.join(".git/config"))
        .unwrap();
    use std::io::Write;
    writeln!(
        config,
        "[url \"https://example.invalid/\"]\n insteadOf = https://github.com/"
    )
    .unwrap();
    drop(config);
    assert!(verify_git(&nested, &context).await.is_err());
    std::fs::remove_dir_all(dir).unwrap();
}
#[tokio::test]
async fn cancellation_kills_grandchild_bound_to_tcp_port() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let script = format!(
        "import socket,time; s=socket.socket(); s.bind(('127.0.0.1',{port})); s.listen(); time.sleep(120)"
    );
    let (tx, c) = ctx();
    let cwd = std::env::temp_dir();
    let child = tokio::spawn(async move {
        run(
            "python",
            &[
                "-I",
                "-c",
                "import sys,subprocess; subprocess.run([sys.executable,'-I','-c',sys.argv[1]])",
                &script,
            ],
            &cwd,
            &c,
            Duration::from_secs(30),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .is_ok()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    tx.send_replace(true);
    assert!(child.await.unwrap().is_err());
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if tokio::net::TcpListener::bind(("127.0.0.1", port))
                .await
                .is_ok()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
}
#[test]
fn invalid_structure_is_rejected() {
    assert!(require_root(Path::new(".")).is_err())
}
#[test]
fn colocated_profiles_and_move_are_independent() {
    let temp = std::env::temp_dir().join(format!("launcher-profile-move-{}", std::process::id()));
    let a = temp.join("a");
    let b = temp.join("b");
    let c = temp.join("c");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    Settings {
        root: a.clone(),
        port: 8101,
        ..Default::default()
    }
    .save(&a.join(PROFILE_DIR))
    .unwrap();
    Settings {
        root: a.clone(),
        port: 8102,
        ..Default::default()
    }
    .save(&b.join(PROFILE_DIR))
    .unwrap();
    std::fs::rename(&a, &c).unwrap();
    let moved = Settings::load(&c.join(PROFILE_DIR)).unwrap();
    assert_eq!((moved.root, moved.port), (c, 8101));
    let external = Settings::load(&b.join(PROFILE_DIR)).unwrap();
    assert_eq!((external.root, external.port), (a, 8102));
    std::fs::remove_dir_all(&temp).unwrap();
}
