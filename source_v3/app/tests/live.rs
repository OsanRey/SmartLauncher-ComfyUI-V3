use launcher_contracts::*;
use launcher_core::Kernel;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

#[tokio::test]
#[ignore = "Uses official ComfyUI and real CPU/CUDA wheels in the acceptance directory"]
async fn real_comfy_lifecycle() {
    let root = PathBuf::from(std::env::var_os("SMART_TEST_ROOT").unwrap());
    let cuda = root.ends_with("comfy-cuda");
    assert!(root.is_absolute() && (root.ends_with("comfy-cpu") || cuda));
    let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    assert!(
        root.parent()
            .unwrap()
            .canonicalize()
            .unwrap()
            .starts_with(workspace)
    );
    let reuse = root.exists() && std::env::var("SMART_TEST_EXISTING").as_deref() == Ok("1");
    if root.exists() {
        if !reuse {
            assert_eq!(installer::pending_cuda(&root), Some(cuda));
        }
    } else {
        std::fs::create_dir(&root).unwrap();
    }
    let events = Arc::new(Mutex::new(Vec::new()));
    let captured = events.clone();
    let sink: Sink = Arc::new(move |e| {
        match &e {
            Event::Console(line) => println!("{}", line.text),
            _ => println!("{e:?}"),
        }
        if !matches!(e, Event::Console(_)) {
            captured.lock().unwrap().push(e)
        }
    });
    let mut kernel = Kernel::new(sink.clone());
    kernel.register(Arc::new(installer::Installer)).unwrap();
    kernel.register(Arc::new(environment::Environment)).unwrap();
    kernel.register(Arc::new(server::Server)).unwrap();
    kernel.register(Arc::new(updates::Updates)).unwrap();
    let source = std::env::var_os("SMART_TEST_WHEELS").map_or(UpdatePackages::Configured, |path| {
        UpdatePackages::Wheels(path.into())
    });
    let mut req = Request {
        root: root.clone(),
        cuda,
        manager_enabled: true,
        port: if cuda { 18297 } else { 18296 },
        update_packages: source.clone(),
        ..Default::default()
    };
    async fn dispatch(k: &Kernel, cmd: &str, r: &Request, events: &Mutex<Vec<Event>>) {
        k.start(cmd, r.clone()).unwrap().await.unwrap();
        assert!(matches!(
            events.lock().unwrap().last(),
            Some(Event::Finished(_, Ok(())))
        ));
    }
    if !reuse {
        if let Some(previous) = installer::pending_components(&root) {
            req.components = previous;
        } else {
            req.components.tag = std::env::var("SMART_TEST_INITIAL_TAG").unwrap_or_default();
        }
        dispatch(
            &kernel,
            if matches!(source, UpdatePackages::Wheels(_)) {
                "install-with-wheels"
            } else {
                "install"
            },
            &req,
            &events,
        )
        .await;
    }
    dispatch(&kernel, "connect", &req, &events).await;
    let handle = kernel.start("start", req.clone()).unwrap();
    tokio::time::timeout(Duration::from_secs(310), async {
        loop {
            if events
                .lock()
                .unwrap()
                .iter()
                .any(|e| matches!(e, Event::Ready(_)))
            {
                break;
            }
            assert!(!handle.is_finished(), "early server exit");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    let (_check_tx, cancel) = tokio::sync::watch::channel(false);
    let verify = Context {
        cancel,
        output: sink.clone(),
    };
    let stats = format!("http://127.0.0.1:{}/system_stats", req.port);
    let info = platform::run(
        "curl.exe",
        &["--fail", "--silent", &stats],
        &root,
        &verify,
        Duration::from_secs(10),
    )
    .await
    .unwrap();
    let info: serde_json::Value = serde_json::from_str(&info).unwrap();
    let device = if cuda { "cuda" } else { "cpu" };
    assert_eq!(info["devices"][0]["type"], device, "{info}");
    let manager = format!("http://127.0.0.1:{}/v2/manager/version", req.port);
    platform::run(
        "curl.exe",
        &["--fail", "--silent", &manager],
        &root,
        &verify,
        Duration::from_secs(10),
    )
    .await
    .unwrap();
    kernel.cancel();
    handle.await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match tokio::net::TcpListener::bind(("127.0.0.1", req.port)).await {
            Ok(listener) => {
                drop(listener);
                break;
            }
            Err(e) if tokio::time::Instant::now() >= deadline => {
                panic!("Port still unavailable: {e}")
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
    let (_tx, cancel) = tokio::sync::watch::channel(false);
    let ctx = Context {
        output: sink,
        cancel,
    };
    // Exercise a real upstream fast-forward using only this test's fresh checkout.
    assert_eq!(
        platform::git(&root, &["remote", "get-url", "origin"], &ctx)
            .await
            .unwrap(),
        environment::ORIGIN
    );
    if std::env::var("SMART_TEST_UPDATE").as_deref() != Ok("1") {
        return;
    }
    dispatch(&kernel, "check", &req, &events).await;
    let (old, new) = events
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find_map(|e| {
            if let Event::Plan(a, b) = e {
                Some((a.clone(), b.clone()))
            } else {
                None
            }
        })
        .unwrap();
    let req = Request {
        revision: format!("{old} {new}"),
        ..req
    };
    dispatch(&kernel, "apply", &req, &events).await;
    assert_eq!(
        platform::git(&root, &["rev-parse", "HEAD"], &ctx)
            .await
            .unwrap(),
        new
    );
    dispatch(&kernel, "check", &req, &events).await;
}
