use installer::Installer;
use launcher_contracts::*;
use std::sync::Arc;
#[tokio::test]
async fn occupied_directory_is_preserved() {
    let root = std::env::temp_dir().join(format!("launcher-install-test-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("mine"), "data").unwrap();
    let (_tx, cancel) = tokio::sync::watch::channel(false);
    let r = Installer
        .execute(
            "install",
            Request {
                root: root.clone(),
                ..Default::default()
            },
            Context {
                output: Arc::new(|_| {}),
                cancel,
            },
        )
        .await;
    assert!(r.is_err());
    assert!(!root.join(".smart-launcher-install").exists());
    assert_eq!(std::fs::read_to_string(root.join("mine")).unwrap(), "data");
    std::fs::remove_file(root.join("mine")).unwrap();
    std::fs::remove_dir(root).unwrap();
}

#[tokio::test]
async fn resumed_install_does_not_replace_an_unowned_venv() {
    let root = std::env::temp_dir().join(format!("launcher-install-owner-{}", std::process::id()));
    let venv = root.join("venv");
    std::fs::create_dir_all(&venv).unwrap();
    let python = platform::path_programs("python.exe")
        .into_iter()
        .next()
        .unwrap();
    let r = Request {
        root: root.clone(),
        components: ComponentSelection {
            python: python.clone(),
            tag: "v0.48.2".into(),
            torch: "2.14.1".into(),
            skip_manager: true,
        },
        ..Default::default()
    };
    let marker = format!(
        "cpu\n{}\nv0.48.2\n2.14.1\ntrue\n{}\n",
        platform::directory_identity(&root).unwrap(),
        python.display()
    );
    std::fs::write(root.join(".smart-launcher-install"), marker).unwrap();
    std::fs::write(venv.join("keep.txt"), "existing environment").unwrap();
    let (_tx, cancel) = tokio::sync::watch::channel(false);
    let result = Installer
        .execute(
            "install",
            r,
            Context {
                output: Arc::new(|_| {}),
                cancel,
            },
        )
        .await;
    let error = result.unwrap_err();
    assert!(error.contains("не принадлежит"), "{error}");
    assert_eq!(
        std::fs::read_to_string(venv.join("keep.txt")).unwrap(),
        "existing environment"
    );
    assert!(!venv.join("Scripts").exists());
    std::fs::remove_dir_all(root).unwrap();
}
