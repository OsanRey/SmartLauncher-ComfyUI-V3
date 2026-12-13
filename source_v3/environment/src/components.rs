use launcher_contracts::*;
use platform::{PRIVATE_GIT, PRIVATE_PYTHON, TransferRate, err, run, runtime_dir};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

struct Distribution {
    name: &'static str,
    directory: &'static str,
    url: &'static str,
    digest: &'static str,
    executable: &'static str,
}
const PYTHON: Distribution = Distribution {
    name: "Python",
    directory: PRIVATE_PYTHON,
    executable: "tools/python.exe",
    url: "https://api.nuget.org/v3-flatcontainer/python/3.14.11/python.3.14.11.nupkg",
    digest: "8a4fa1ea5416120d30b6488ac4757cd0ccca3f132e3b7da22d696ccad30090ae",
};
const GIT: Distribution = Distribution {
    name: "Git",
    directory: PRIVATE_GIT,
    executable: "cmd/git.exe",
    url: "https://github.com/git-for-windows/git/releases/download/v2.56.1.windows.2/MinGit-2.56.1.2-64-bit.zip",
    digest: "e9a9cad9be796c049d2bf709aadb728d85615011675b8e0c67548bda66f30d28",
};
const PYTHON_PROBE: &str = "import sys,struct,ensurepip,venv,ssl,sysconfig; assert (3,10) <= sys.version_info[:2] <= (3,14) and struct.calcsize('P')==8 and sys.prefix==sys.base_prefix and not sysconfig.get_config_var('Py_GIL_DISABLED'); print(sys.executable)";
fn legacy_managed(path: &Path) -> bool {
    path.ancestors()
        .any(|p| p.file_name().is_some_and(|n| n == "CPython-3.13.17-x64"))
}
pub async fn validate_python(path: &Path, ctx: &Context) -> Result<()> {
    if !path.is_absolute() || !path.is_file() {
        return Err("Укажите полный путь к базовому python.exe".into());
    }
    if legacy_managed(path) {
        return Err(
            "Устаревший управляемый Python. Очистите поле Python и выберите компоненты заново"
                .into(),
        );
    }
    probe(path, &PYTHON, ctx).await.map(|_| ())
}
async fn probe(exe: &Path, dist: &Distribution, ctx: &Context) -> Result<String> {
    let args: &[&str] = if dist.name == "Python" {
        &["-I", "-B", "-c", PYTHON_PROBE]
    } else {
        &["--version"]
    };
    run(
        exe,
        args,
        &std::env::temp_dir(),
        ctx,
        Duration::from_secs(20),
    )
    .await
}
pub async fn find_python(ctx: &Context) -> Result<Option<PathBuf>> {
    let runtime = runtime_dir()?;
    let managed = runtime.join(PYTHON.directory).join(PYTHON.executable);
    if managed.is_file() {
        let known = run(
            &managed,
            &[
                "-I",
                "-B",
                "-c",
                "import platform,sys; assert platform.python_version()==sys.argv[1]",
                platform::PRIVATE_PYTHON_VERSION,
            ],
            &runtime,
            ctx,
            Duration::from_secs(20),
        )
        .await;
        if known.is_ok() && probe(&managed, &PYTHON, ctx).await.is_ok() {
            return Ok(Some(managed));
        }
    }
    if runtime.join("CPython-3.13.17-x64").is_dir() {
        return Ok(None);
    }
    let mut paths = platform::path_programs("python.exe");
    for minor in (10..=14).rev() {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let local = PathBuf::from(local);
            paths.push(local.join(format!("Programs/Python/Python3{minor}/python.exe")));
            paths.push(local.join(format!("Python/pythoncore-3.{minor}-64/python.exe")));
        }
        if let Some(base) = std::env::var_os("ProgramFiles") {
            paths.push(PathBuf::from(base).join(format!("Python3{minor}/python.exe")));
        }
    }
    for p in paths {
        ctx.check()?;
        if !p.is_file()
            || legacy_managed(&p)
            || p.parent()
                .and_then(Path::file_name)
                .is_some_and(|s| s.eq_ignore_ascii_case("WindowsApps"))
        {
            continue;
        }
        if let Ok(base) = probe(&p, &PYTHON, ctx).await {
            let base = PathBuf::from(base);
            if base.is_absolute() && base.is_file() {
                return Ok(Some(base));
            }
        }
    }
    Ok(None)
}
async fn provision(dist: &'static Distribution, ctx: &Context) -> Result<PathBuf> {
    let parent = runtime_dir()?;
    fs::create_dir_all(&parent).map_err(err)?;
    let final_dir = parent.join(dist.directory);
    if final_dir.exists() {
        return Err(format!(
            "Компонент {} повреждён или недоступен: {}",
            dist.name,
            final_dir.display()
        ));
    }
    let stage = tempfile::Builder::new()
        .prefix("prepare-")
        .tempdir_in(&parent)
        .map_err(err)?;
    let archive = stage.path().join("archive");
    let content = stage.path().join("content");
    let client = reqwest::Client::builder()
        .https_only(true)
        .user_agent("SmartLauncher/3")
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(err)?;
    download(&client, dist, &archive, ctx).await?;
    ctx.progress(format!("Распаковка и проверка {}", dist.name));
    let out = content.clone();
    let guard = ctx.clone();
    tokio::task::spawn_blocking(move || -> Result<()> {
        let mut zip = zip::ZipArchive::new(fs::File::open(archive).map_err(err)?).map_err(err)?;
        let total = zip.len() as u64;
        let stage = format!("Распаковка {}", dist.name);
        let mut last = Instant::now();
        for i in 0..zip.len() {
            guard.check()?;
            let mut item = zip.by_index(i).map_err(err)?;
            let path = out.join(
                item.enclosed_name()
                    .ok_or("Некорректный путь внутри архива")?,
            );
            if item.is_dir() {
                fs::create_dir_all(path).map_err(err)?;
            } else {
                fs::create_dir_all(path.parent().ok_or("Пустой путь")?).map_err(err)?;
                std::io::copy(&mut item, &mut fs::File::create_new(path).map_err(err)?)
                    .map_err(err)?;
            }
            if last.elapsed() >= Duration::from_millis(150) || i as u64 + 1 == total {
                guard.activity(Activity {
                    measurement: Some(Measurement::Units {
                        done: i as u64 + 1,
                        total,
                    }),
                    ..Activity::new(stage.clone())
                });
                last = Instant::now();
            }
        }
        Ok(())
    })
    .await
    .map_err(err)??;
    ctx.progress(format!("Проверка {}", dist.name));
    let exe = content.join(dist.executable);
    probe(&exe, dist, ctx).await?;
    if dist.name == "Python" {
        run(
            &exe,
            &[
                "-I",
                "-B",
                "-c",
                "import platform,sys; assert platform.python_version()==sys.argv[1]",
                platform::PRIVATE_PYTHON_VERSION,
            ],
            &content,
            ctx,
            Duration::from_secs(20),
        )
        .await?;
    }
    ctx.check()?;
    fs::rename(&content, &final_dir).map_err(err)?;
    let exe = final_dir.join(dist.executable);
    (ctx.output)(Event::Log(
        dist.name.into(),
        format!("Установлен: {}", exe.display()),
    ));
    Ok(exe)
}
enum TransferError {
    Network(reqwest::Error),
    Local(String),
}

async fn download(
    client: &reqwest::Client,
    dist: &Distribution,
    path: &Path,
    ctx: &Context,
) -> Result<()> {
    let stage = format!("Загрузка {}", dist.name);
    let mut cancel = ctx.cancel.clone();
    for attempt in 1..=3 {
        ctx.check()?;
        if attempt == 1 {
            ctx.activity(Activity {
                state: ActivityState::Waiting,
                detail: Some("Ожидание ответа источника".into()),
                ..Activity::new(stage.clone())
            });
        }
        let transfer = async {
            let mut response = client
                .get(dist.url)
                .send()
                .await
                .map_err(TransferError::Network)?
                .error_for_status()
                .map_err(TransferError::Network)?;
            let total = response.content_length();
            let mut file = fs::File::create(path).map_err(|e| TransferError::Local(err(e)))?;
            let mut hasher = Sha256::new();
            let mut received = 0u64;
            let meter = TransferRate::new(0);
            let mut last = Instant::now();
            ctx.activity(Activity {
                measurement: Some(meter.sample(0, total)),
                ..Activity::new(stage.clone())
            });
            while let Some(chunk) = response.chunk().await.map_err(TransferError::Network)? {
                received += chunk.len() as u64;
                if received > 160 * 1024 * 1024 {
                    return Err(TransferError::Local("Превышен размер дистрибутива".into()));
                }
                hasher.update(&chunk);
                file.write_all(&chunk)
                    .map_err(|e| TransferError::Local(err(e)))?;
                if last.elapsed() >= Duration::from_millis(150) || total == Some(received) {
                    ctx.activity(Activity {
                        measurement: Some(meter.sample(received, total)),
                        ..Activity::new(stage.clone())
                    });
                    last = Instant::now();
                }
            }
            ctx.activity(Activity {
                measurement: Some(meter.sample(received, total)),
                ..Activity::new(stage.clone())
            });
            if format!("{:x}", hasher.finalize()) != dist.digest {
                return Err(TransferError::Local(format!(
                    "{}: контрольная сумма SHA-256 не совпадает",
                    dist.name
                )));
            }
            Ok(())
        };
        match tokio::select! {biased;_=cancel.wait_for(|b|*b)=>return Err(CANCELLED.into()), result=transfer=>result}
        {
            Ok(()) => return Ok(()),
            Err(TransferError::Local(e)) => return Err(e),
            Err(TransferError::Network(e)) => {
                let retry = e.is_connect()
                    || e.is_timeout()
                    || e.is_body()
                    || e.is_decode()
                    || e.is_request()
                    || e.status().is_some_and(|status| status.is_server_error());
                if !retry || attempt == 3 {
                    return Err(format!("Сетевая ошибка при загрузке {}: {e}", dist.name));
                }
                ctx.activity(Activity {
                    state: ActivityState::Retrying,
                    detail: Some(format!("Сбой соединения. Попытка {} из 3", attempt + 1)),
                    ..Activity::new(stage.clone())
                });
            }
        }
    }
    unreachable!("last attempt returns a result")
}
pub async fn ensure(ctx: &Context, allow_install: bool, continue_install: bool) -> Result<PathBuf> {
    ctx.progress("Проверка Python x64 и Git");
    let mut python = find_python(ctx).await?;
    let git = match platform::git_path() {
        Some(path) => probe(&path, &GIT, ctx).await.is_ok(),
        None => false,
    };
    ctx.check()?;
    let mut missing = Vec::new();
    if python.is_none() {
        missing.push("Python x64")
    }
    if !git {
        missing.push("Git")
    }
    if !missing.is_empty() && !allow_install {
        let list = missing.join(", ");
        (ctx.output)(Event::Missing(list.clone(), continue_install));
        return Err(format!("Требуется установить {list}"));
    }
    if !git {
        provision(&GIT, ctx).await?;
    }
    if python.is_none() {
        python = Some(provision(&PYTHON, ctx).await?);
    }
    python.ok_or("Python недоступен".into())
}
pub async fn ensure_git(ctx: &Context) -> Result<()> {
    ctx.progress("Проверка Git");
    if let Some(path) = platform::git_path() {
        if probe(&path, &GIT, ctx).await.is_ok() {
            return Ok(());
        }
    }
    ctx.check()?;
    provision(&GIT, ctx).await?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    #[tokio::test]
    async fn interrupted_body_restarts_and_reports_measured_transfer() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let body = vec![42u8; 256 * 1024];
        let dist = Distribution {
            name: "fixture",
            directory: "",
            executable: "",
            url: Box::leak(
                format!("http://{}/archive", listener.local_addr().unwrap()).into_boxed_str(),
            ),
            digest: Box::leak(format!("{:x}", Sha256::digest(&body)).into_boxed_str()),
        };
        let payload = body.clone();
        let server = tokio::spawn(async move {
            for attempt in 1..=2 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = [0; 4096];
                assert!(socket.read(&mut request).await.unwrap() > 0);
                socket
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            payload.len()
                        )
                        .as_bytes(),
                    )
                    .await
                    .unwrap();
                if attempt == 1 {
                    socket.write_all(&payload[..4096]).await.unwrap();
                    continue;
                }
                for chunk in payload.chunks(64 * 1024) {
                    tokio::time::sleep(Duration::from_millis(180)).await;
                    socket.write_all(chunk).await.unwrap();
                }
            }
        });
        let (_tx, cancel) = tokio::sync::watch::channel(false);
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        let ctx = Context {
            cancel,
            output: Arc::new(move |event| sink.lock().unwrap().push(event)),
        };
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(8))
            .build()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("archive");
        download(&client, &dist, &path, &ctx).await.unwrap();
        server.await.unwrap();
        assert_eq!(fs::read(path).unwrap(), body);
        let events = events.lock().unwrap();
        assert!(
            events
                .iter()
                .any(|e| matches!(e,Event::Progress(a) if a.state==ActivityState::Waiting))
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e,Event::Progress(a) if a.state==ActivityState::Retrying))
        );
        assert!(events.iter().any(|e|matches!(e,Event::Progress(Activity{measurement:Some(Measurement::Bytes{done,total:Some(total),per_second:Some(rate)}),..}) if done> &0 && done<total && rate>&0)));
        assert!(
            matches!(events.last(),Some(Event::Progress(a)) if a.measurement.as_ref().and_then(Measurement::percent)==Some(100))
        );
    }

    #[tokio::test]
    async fn cancel_interrupts_socket_wait() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dist = Distribution {
            name: "fixture",
            directory: "",
            executable: "",
            digest: "",
            url: Box::leak(
                format!("http://{}/archive", listener.local_addr().unwrap()).into_boxed_str(),
            ),
        };
        let (tx, cancel) = tokio::sync::watch::channel(false);
        let trigger = tokio::spawn(async move {
            let (_socket, _) = listener.accept().await.unwrap();
            tx.send_replace(true);
        });
        let ctx = Context {
            cancel,
            output: Arc::new(|_| {}),
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("archive");
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            download(&client, &dist, &path, &ctx),
        )
        .await
        .unwrap();
        trigger.await.unwrap();
        assert_eq!(result.unwrap_err(), CANCELLED);
        assert!(!path.exists());
    }
}
