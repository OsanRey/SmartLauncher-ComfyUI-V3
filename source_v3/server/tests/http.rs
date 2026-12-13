use server::ready;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn probe(stats: &'static str, html: &'static str) -> bool {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        for body in [stats, html] {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0; 4096];
            sock.read(&mut buf).await.unwrap();
            sock.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        }
    });
    let result = ready(
        &reqwest::Client::builder().no_proxy().build().unwrap(),
        &url,
    )
    .await;
    task.abort();
    result
}
#[tokio::test]
async fn api_and_frontend_both_required() {
    let stats = r#"{"system":{},"devices":[]}"#;
    let html = r#"<div id="vue-app"></div><script type="module" src="/assets/app.js"></script>"#;
    assert!(probe(stats, html).await);
    assert!(!probe(stats, "proxy login").await);
    assert!(!probe("{}", html).await);
}
