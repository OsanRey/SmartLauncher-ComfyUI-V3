use launcher_contracts::*;
use platform::{err, python, require_root, run_server};
use std::time::Duration;
pub struct Server;

pub fn validate_connection(port: u16, args: &[String]) -> Result<()> {
    let reserved = [
        "--port",
        "--listen",
        "--enable-cors-header",
        "--tls-keyfile",
        "--tls-certfile",
    ];
    if port == 0
        || args.iter().any(|arg| {
            let flag = arg.split('=').next().unwrap_or("");
            flag.starts_with("--")
                && flag.len() > 2
                && reserved.iter().any(|name| name.starts_with(flag))
        })
    {
        return Err("Проверьте порт и аргументы подключения".into());
    }
    Ok(())
}

fn lan_candidate(ip: &std::net::Ipv4Addr) -> bool {
    ip.octets()[0] != 0 && ip.octets()[0] < 224 && !ip.is_loopback() && !ip.is_link_local()
}

async fn report_lan(client: &reqwest::Client, r: &Request, ctx: &Context) {
    let message = match platform::lan_ipv4(&r.root, ctx).await {
        Err(_) => "Не удалось опросить сетевые адаптеры Windows".to_string(),
        Ok(mut ips) => {
            ips.retain(lan_candidate);
            ips.sort_unstable();
            ips.dedup();
            let mut urls = Vec::new();
            for ip in &ips {
                let url = format!("http://{ip}:{}", r.port);
                if ready(client, &url).await {
                    urls.push(url);
                }
            }
            if ips.is_empty() {
                "Нет активного физического адаптера с подходящим IPv4".into()
            } else if urls.is_empty() {
                "ComfyUI отвечает на localhost, но проверка LAN не прошла. Проверьте VPN и брандмауэр".into()
            } else {
                format!(
                    "{} · проверено с этого ПК. Если нет доступа из той же сети, проверьте VPN и входящие правила брандмауэра для Python (TCP {}, профиль сети).",
                    urls.join("  "),
                    r.port
                )
            }
        }
    };
    (ctx.output)(Event::Log("LAN".into(), message));
}

pub async fn ready(client: &reqwest::Client, url: &str) -> bool {
    async {
        let response = client
            .get(format!("{url}/system_stats"))
            .send()
            .await?
            .error_for_status()?
            .json::<serde_json::Value>()
            .await?;
        let html = client
            .get(url)
            .send()
            .await?
            .error_for_status()?
            .text()
            .await?;
        Ok::<_, reqwest::Error>(
            response["system"].is_object()
                && response["devices"].is_array()
                && html.contains("vue-app")
                && html.contains("<script"),
        )
    }
    .await
    .unwrap_or(false)
}
impl Module for Server {
    fn commands(&self) -> &'static [&'static str] {
        &["start"]
    }
    fn execute(&self, _: &'static str, r: Request, ctx: Context) -> Task {
        Box::pin(async move {
            ctx.progress("Проверка каталога ComfyUI и порта");
            require_root(&r.root)?;
            platform::verify_git(&r.root, &ctx).await?;
            let _lock = platform::installation_lock(&r.root)?;
            if r.root.join(".smart-launcher-install").exists()
                || r.root.join(".git/smart-launcher-pending").exists()
                || r.root.join(".git/smart-launcher-transaction").exists()
            {
                return Err("Завершите прерванную установку или обновление".into());
            }
            validate_connection(r.port, &r.args)?;
            let listen = if r.lan { "0.0.0.0" } else { "127.0.0.1" };
            drop(
                tokio::net::TcpListener::bind((listen, r.port))
                    .await
                    .map_err(|e| format!("Порт {} недоступен: {e}", r.port))?,
            );
            let port = r.port.to_string();
            let mut args = vec!["-u", "main.py", "--listen", listen, "--port", &port];
            if !r.cuda && !r.args.iter().any(|a| a == "--cpu") {
                args.push("--cpu")
            }
            if r.manager_enabled {
                environment::manager::require_ready(&r.root, &ctx).await?;
                args.push("--enable-manager");
            }
            args.extend(
                r.args
                    .iter()
                    .map(String::as_str)
                    .filter(|arg| !platform::manager_arg(arg)),
            );
            let client = reqwest::Client::builder()
                .no_proxy()
                .pool_max_idle_per_host(0)
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(3))
                .build()
                .map_err(err)?;
            let url = format!("http://127.0.0.1:{port}");
            ctx.activity(Activity {
                state: ActivityState::Waiting,
                ..Activity::new("Ожидание HTTP API и интерфейса ComfyUI")
            });
            let git = if r.manager_enabled {
                platform::git_path()
            } else {
                None
            };
            (ctx.output)(Event::Log(
                "ComfyUI".into(),
                format!("--listen {listen} --port {port}"),
            ));
            let p = run_server(python(&r.root), &args, &r.root, &ctx, git.as_deref());
            tokio::pin!(p);
            let probe = async {
                let mut first = true;
                loop {
                    if ready(&client, &url).await {
                        break;
                    }
                    if first {
                        first = false;
                        ctx.activity(Activity {
                            state: ActivityState::Retrying,
                            detail: Some("Сервер ещё не готов. Проверка повторяется".into()),
                            ..Activity::new("Ожидание HTTP API и интерфейса ComfyUI")
                        });
                    }
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            };
            tokio::select! {
                result=&mut p=>{result?;return Err("Сервер завершился до готовности".into())},
                result=tokio::time::timeout(Duration::from_secs(300),probe)=>{result.map_err(|_|"Сервер не ответил за пять минут")?;}
            }
            (ctx.output)(Event::Ready(url));
            let diagnostics = async {
                if r.lan {
                    report_lan(&client, &r, &ctx).await;
                }
            };
            let result = tokio::select! {
                result = &mut p => result,
                _ = diagnostics => p.await,
            };
            match result {
                Err(e) if e == CANCELLED => Ok(()),
                Ok(_) => Err("Сервер завершился".into()),
                Err(e) => Err(e),
            }
        })
    }
}

#[test]
fn rejects_non_lan_destinations() {
    for ip in [
        "127.0.0.1",
        "0.0.0.0",
        "169.254.1.1",
        "224.0.0.1",
        "255.255.255.255",
    ] {
        assert!(!lan_candidate(&ip.parse().unwrap()));
    }
    for ip in ["192.168.0.133", "10.2.3.4", "172.19.0.1"] {
        assert!(lan_candidate(&ip.parse().unwrap()));
    }
}
