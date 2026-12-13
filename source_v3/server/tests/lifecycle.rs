use launcher_contracts::*;
use server::Server;
use std::{process::Command, sync::Arc};
#[tokio::test]
async fn conflict_and_crash_are_reported_separately() {
    let root = std::env::temp_dir().join(format!("launcher-server-test-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(&root)
            .status()
            .unwrap()
            .success()
    );
    std::fs::create_dir(root.join("comfy")).unwrap();
    std::fs::write(
        root.join("main.py"),
        "import sys\nraise RuntimeError('fixture-crash manager=' + str('--enable-manager' in sys.argv))\n",
    )
    .unwrap();
    std::fs::write(root.join("requirements.txt"), "").unwrap();
    let status = Command::new("python")
        .args(["-I", "-m", "venv", "--without-pip", "venv"])
        .current_dir(&root)
        .status()
        .unwrap();
    assert!(status.success());
    let bound = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let r = Request {
        root: root.clone(),
        port: bound.local_addr().unwrap().port(),
        ..Default::default()
    };
    let (_tx, cancel) = tokio::sync::watch::channel(false);
    let c = Context {
        cancel,
        output: Arc::new(|_| {}),
    };
    let msg = Server
        .execute("start", r.clone(), c.clone())
        .await
        .unwrap_err();
    assert!(msg.contains("Порт"), "{msg}");
    drop(bound);
    for flag in ["--listen=0.0.0.0", "--lis", "--port", "--por=9999"] {
        let request = Request {
            args: vec![flag.into()],
            ..r.clone()
        };
        assert!(
            Server
                .execute("start", request, c.clone())
                .await
                .unwrap_err()
                .contains("аргументы")
        );
    }
    let disabled = Request {
        args: vec![
            "--enable-manager-legacy-ui".into(),
            "--enable-manager".into(),
        ],
        ..r.clone()
    };
    let msg = Server
        .execute("start", disabled, c.clone())
        .await
        .unwrap_err();
    assert!(msg.contains("fixture-crash manager=False"), "{msg}");
    let enabled = Request {
        manager_enabled: true,
        ..r
    };
    let msg = Server
        .execute("start", enabled.clone(), c.clone())
        .await
        .unwrap_err();
    assert!(msg.contains("manager_requirements.txt"), "{msg}");
    std::fs::write(
        root.join("manager_requirements.txt"),
        "comfyui_manager==4.5",
    )
    .unwrap();
    let msg = Server
        .execute("start", enabled.clone(), c.clone())
        .await
        .unwrap_err();
    assert!(msg.contains("«Подключить Manager»"), "{msg}");
    let packages = root.join("venv/Lib/site-packages");
    let metadata = packages.join("comfyui_manager-4.5.dist-info");
    std::fs::create_dir(&metadata).unwrap();
    std::fs::write(
        metadata.join("METADATA"),
        "Name: comfyui-manager\nVersion: 4.5\n",
    )
    .unwrap();
    std::fs::write(
        packages.join("comfyui_manager.py"),
        "def prestartup(): pass\ndef start(): pass\n",
    )
    .unwrap();
    let msg = Server.execute("start", enabled, c).await.unwrap_err();
    assert!(msg.contains("fixture-crash manager=True"), "{msg}");
    std::fs::remove_dir_all(&root).unwrap();
}
