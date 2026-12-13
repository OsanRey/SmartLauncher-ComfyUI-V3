use launcher_contracts::*;
use launcher_core::Kernel;
use std::sync::{Arc, Mutex};

struct Probe;
impl Module for Probe {
    fn commands(&self) -> &'static [&'static str] {
        &["fail", "panic", "hold"]
    }
    fn execute(&self, cmd: &'static str, _: Request, mut c: Context) -> Task {
        Box::pin(async move {
            match cmd {
                "hold" => {
                    let _ = c.cancel.wait_for(|b| *b).await;
                    Ok(())
                }
                "panic" => panic!("injected panic"),
                _ => Err("injected failure".into()),
            }
        })
    }
}
struct Independent;
impl Module for Independent {
    fn commands(&self) -> &'static [&'static str] {
        &["independent"]
    }
    fn execute(&self, _: &'static str, _: Request, _: Context) -> Task {
        Box::pin(async { Ok(()) })
    }
}
#[tokio::test]
async fn optional_component_isolated_from_healthy_component() {
    for enabled in [true, false] {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let events = seen.clone();
        let mut kernel = Kernel::new(Arc::new(move |e| events.lock().unwrap().push(e)));
        kernel.register(Arc::new(Independent)).unwrap();
        if enabled {
            kernel.register(Arc::new(Probe)).unwrap();
            assert!(kernel.register(Arc::new(Probe)).is_err());
            for cmd in ["fail", "panic"] {
                kernel
                    .start(cmd, Request::default())
                    .unwrap()
                    .await
                    .unwrap();
                assert!(matches!(
                    seen.lock().unwrap().last(),
                    Some(Event::Finished(_, Err(_)))
                ));
            }
            let active = kernel.start("hold", Request::default()).unwrap();
            assert!(kernel.start("independent", Request::default()).is_err());
            kernel.cancel();
            active.await.unwrap();
        } else {
            assert!(kernel.start("fail", Request::default()).is_err())
        }
        kernel
            .start("independent", Request::default())
            .unwrap()
            .await
            .unwrap();
        assert!(matches!(
            seen.lock().unwrap().last(),
            Some(Event::Finished(_, Ok(())))
        ));
    }
}
