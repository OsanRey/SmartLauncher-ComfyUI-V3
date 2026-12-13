use models::{
    queue::{self, Command, State, Update},
    *,
};
async fn check(link: &str) {
    let tmp = tempfile::tempdir().unwrap();
    let c = client().unwrap();
    let tokens = Tokens::default();
    let files = resolve(&c, link, &tokens).await.unwrap();
    let f = files
        .into_iter()
        .filter(|f| f.bytes.is_some_and(|n| n > 0 && n < 10_000_000))
        .min_by_key(|f| f.bytes)
        .expect("small public file");
    let target = tmp.path().join(&f.name);
    let (send, mut events) = tokio::sync::mpsc::unbounded_channel();
    let queue = queue::start(tmp.path().into(), c, tokens, move |e| {
        let _ = send.send(e);
    })
    .unwrap();
    queue.send(Command::Add(f, tmp.path().into())).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(90), async {
        loop {
            match events.recv().await.unwrap() {
                Update::List(jobs) => {
                    if let Some(job) = jobs.first() {
                        match &job.state {
                            State::Done => break,
                            State::Failed(e) => panic!("{e}"),
                            _ => {}
                        }
                    }
                }
                Update::Message(e) => panic!("{e}"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert!(target.metadata().unwrap().len() > 0);
}
#[tokio::test]
#[ignore = "public network"]
async fn civitai() {
    check("https://civitai.com/models/7808").await
}
#[tokio::test]
#[ignore = "public network"]
async fn huggingface() {
    check("https://huggingface.co/hf-internal-testing/tiny-random-bert/blob/main/model.safetensors")
        .await
}
#[tokio::test]
#[ignore = "public network"]
async fn direct() {
    check("https://raw.githubusercontent.com/Comfy-Org/ComfyUI/master/README.md").await
}
