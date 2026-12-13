use models::{
    queue::{self, Command, History, State, Update},
    *,
};
use sha2::{Digest, Sha256};
use std::time::Duration;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::mpsc,
};
async fn request(l: &TcpListener) -> (TcpStream, String) {
    let (mut socket, _) = tokio::time::timeout(Duration::from_secs(8), l.accept())
        .await
        .unwrap()
        .unwrap();
    let mut reader = BufReader::new(&mut socket);
    let mut headers = String::new();
    loop {
        let mut line = String::new();
        assert!(reader.read_line(&mut line).await.unwrap() > 0);
        if line == "\r\n" {
            break;
        }
        headers.push_str(&line.to_lowercase());
    }
    (socket, headers)
}
async fn wait(rx: &mut mpsc::UnboundedReceiver<Update>, test: impl Fn(&[queue::Job]) -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match rx.recv().await.unwrap() {
                Update::List(j) if test(&j) => break,
                Update::Message(e) => panic!("{e}"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
}
fn item(base: &str, name: &str) -> Candidate {
    Candidate {
        name: name.into(),
        label: name.into(),
        url: format!("{base}/{name}"),
        bytes: Some(6),
        category: None,
        sha256: Some(format!("{:x}", Sha256::digest(b"abcdef"))),
    }
}
fn start(
    path: &std::path::Path,
) -> (
    mpsc::UnboundedSender<Command>,
    mpsc::UnboundedReceiver<Update>,
) {
    let (tx, rx) = mpsc::unbounded_channel();
    let queue = queue::start(
        path.into(),
        client().unwrap(),
        Tokens::default(),
        move |e| {
            let _ = tx.send(e);
        },
    )
    .unwrap();
    (queue, rx)
}
#[tokio::test]
async fn broken_connection_resumes_verified_bytes_and_preserves_existing_file() {
    let dir = tempfile::tempdir().unwrap();
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let (tx, mut rx) = start(dir.path());
    let f = item(&base, "model.bin");
    tx.send(Command::Add(f.clone(), dir.path().into())).unwrap();
    let (mut first, _) = request(&l).await;
    first
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nETag: \"A\"\r\n\r\nabc")
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(first);
    let (mut second, h) = request(&l).await;
    assert!(h.contains("range: bytes=3-") && h.contains("if-range: \"a\""));
    second.write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 3-5/6\r\nContent-Length: 3\r\n\r\ndef").await.unwrap();
    wait(&mut rx, |j| j.iter().any(|j| j.state == State::Done)).await;
    tx.send(Command::Add(f, dir.path().into())).unwrap();
    loop {
        if let Update::Message(e) = rx.recv().await.unwrap() {
            assert!(e.contains("существует"));
            break;
        }
    }
    assert_eq!(
        std::fs::read(dir.path().join("model.bin")).unwrap(),
        b"abcdef"
    );
}
#[tokio::test]
async fn pending_edits_cancel_continue_checksum_retry_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let (tx, mut rx) = start(dir.path());
    for name in ["a.bin", "b.bin", "c.bin"] {
        tx.send(Command::Add(item(&base, name), dir.path().into()))
            .unwrap()
    }
    let (_held, _) = request(&l).await;
    wait(&mut rx, |j| j.len() == 3).await;
    tx.send(Command::Remove(2)).unwrap();
    wait(&mut rx, |j| j.len() == 2).await;
    tx.send(Command::Clear).unwrap();
    wait(&mut rx, |j| j.len() == 1).await;
    tx.send(Command::Add(item(&base, "d.bin"), dir.path().into()))
        .unwrap();
    tx.send(Command::Cancel(1)).unwrap();
    let (mut second, h) = request(&l).await;
    assert!(h.contains("/d.bin"));
    second
        .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 6\r\n\r\nxxxxxx")
        .await
        .unwrap();
    wait(&mut rx, |j| {
        j[0].state == State::Cancelled && matches!(j[1].state, State::Failed(_))
    })
    .await;
    assert!(!dir.path().join("d.bin").exists());
    tx.send(Command::Retry(2)).unwrap();
    let (_third, _) = request(&l).await;
    drop(tx);
    while rx.recv().await.is_some() {}
    let (next, mut restored) = start(dir.path());
    let (mut last, h) = request(&l).await;
    assert!(h.contains("/d.bin"));
    last.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nabcdef")
        .await
        .unwrap();
    wait(&mut restored, |j| {
        j[0].state == State::Cancelled && j[1].state == State::Done
    })
    .await;

    next.send(Command::Add(item(&base, "active.bin"), dir.path().into()))
        .unwrap();
    let (_held, _) = request(&l).await;
    next.send(Command::Add(item(&base, "waiting.bin"), dir.path().into()))
        .unwrap();
    wait(&mut restored, |j| {
        j.len() == 4 && j[2].state == State::Active
    })
    .await;
    next.send(Command::Remove(3)).unwrap();
    next.send(Command::ClearHistory(History::Errors)).unwrap();
    wait(&mut restored, |j| {
        j.len() == 3 && j[0].state == State::Done && j[1].state == State::Active
    })
    .await;
    next.send(Command::ClearHistory(History::Completed))
        .unwrap();
    wait(&mut restored, |j| {
        j.len() == 2 && j[0].state == State::Active && j[1].state == State::Waiting
    })
    .await;
    assert_eq!(std::fs::read(dir.path().join("d.bin")).unwrap(), b"abcdef");
    next.send(Command::ClearHistory(History::Inactive)).unwrap();
    wait(&mut restored, |j| {
        j.len() == 1 && j[0].file.name == "active.bin" && j[0].state == State::Active
    })
    .await;
    let persisted: Vec<queue::Job> = load(&dir.path().join("model-queue.json")).unwrap();
    assert_eq!(persisted.len(), 1);
    assert!(persisted[0].state == State::Active);
}
#[tokio::test]
async fn metadata_access_errors_exclude_body_and_query() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let u = format!(
        "http://{}/file.bin?sig=private-query",
        l.local_addr().unwrap()
    );
    for (status, expected) in [("401 Unauthorized", "токен"), ("403 Forbidden", "права")]
    {
        let url = u.clone();
        let lookup = tokio::spawn(async move {
            resolve(
                &client().unwrap(),
                &url,
                &Tokens {
                    civitai: "test-c".into(),
                    huggingface: "test-h".into(),
                },
            )
            .await
        });
        let (mut socket, headers) = request(&l).await;
        assert!(!headers.contains("authorization:"));
        socket.write_all(format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: 12\r\n\r\nprivate-body").as_bytes()).await.unwrap();
        let err = lookup.await.unwrap().err().unwrap();
        assert!(err.contains(expected));
        assert!(!err.contains("private"));
    }
}
#[tokio::test]
async fn range_ignored_restarts_from_zero() {
    let tmp = tempfile::tempdir().unwrap();
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let (tx, mut rx) = start(tmp.path());
    tx.send(Command::Add(item(&base, "whole.bin"), tmp.path().into()))
        .unwrap();
    let (mut first, _) = request(&l).await;
    first
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nabc")
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(first);
    let (mut next, h) = request(&l).await;
    assert!(h.contains("range: bytes=3-"));
    next.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nabcdef")
        .await
        .unwrap();
    wait(&mut rx, |j| j.iter().any(|j| j.state == State::Done)).await;
    assert_eq!(
        std::fs::read(tmp.path().join("whole.bin")).unwrap(),
        b"abcdef"
    );
}
#[test]
fn category_destinations_and_custom_folder() {
    let root = tempfile::tempdir().unwrap();
    let custom = tempfile::tempdir().unwrap();
    for (i, expected) in [
        "checkpoints",
        "diffusion_models",
        "loras",
        "vae",
        "controlnet",
        "text_encoders",
        "clip_vision",
        "upscale_models",
        "embeddings",
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(
            destination(root.path(), i, custom.path()).unwrap(),
            root.path().join("models").join(expected)
        );
    }
    assert_eq!(
        destination(root.path(), 9, custom.path()).unwrap(),
        custom.path()
    );
    assert!(destination(root.path(), 9, std::path::Path::new("missing")).is_err());
}
#[tokio::test]
async fn destination_created_during_transfer_survives_publication() {
    let dir = tempfile::tempdir().unwrap();
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let (tx, mut rx) = start(dir.path());
    tx.send(Command::Add(item(&base, "race.bin"), dir.path().into()))
        .unwrap();
    let (mut socket, _) = request(&l).await;
    let target = dir.path().join("race.bin");
    std::fs::write(&target, b"existing").unwrap();
    socket
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nabcdef")
        .await
        .unwrap();
    wait(&mut rx, |jobs| {
        jobs.iter().any(|j| matches!(j.state, State::Failed(_)))
    })
    .await;
    assert_eq!(std::fs::read(target).unwrap(), b"existing");
}

#[tokio::test]
async fn queue_retries_a_failed_commit_and_processes_the_next_download() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (tx, mut rx) = start(dir.path());
    for name in ["first.bin", "second.bin"] {
        tx.send(Command::Add(item(&base, name), dir.path().into()))
            .unwrap();
    }
    let (mut socket, _) = request(&listener).await;
    wait(&mut rx, |jobs| {
        jobs.len() == 2 && jobs[0].state == State::Active
    })
    .await;
    let path = dir.path().join("model-queue.json");
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&path)
        .unwrap();
    let response = b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nabcdef";
    socket.write_all(response).await.unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if let Update::Message(message) = rx.recv().await.unwrap() {
                assert!(
                    message.contains("ожидает восстановления записи"),
                    "{message}"
                );
                break;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        std::fs::read(dir.path().join("first.bin")).unwrap(),
        b"abcdef"
    );
    drop(lock);
    let (mut socket, _) = request(&listener).await;
    socket.write_all(response).await.unwrap();
    wait(&mut rx, |jobs| {
        jobs.iter().all(|job| job.state == State::Done)
    })
    .await;
    let last: Vec<queue::Job> = load(&path).unwrap();
    assert!(last.iter().all(|job| job.state == State::Done));
}
