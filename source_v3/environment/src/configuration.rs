use launcher_contracts::*;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub fn validate(selection: &ComponentSelection) -> Result<()> {
    for (name, value) in [
        ("PyTorch", selection.torch.as_str()),
        ("ComfyUI", selection.tag.trim_start_matches('v')),
    ] {
        if !value.is_empty()
            && (value.split('.').count() != 3
                || !value.split('.').all(|n| {
                    !n.is_empty()
                        && n.bytes().all(|b| b.is_ascii_digit())
                        && n.parse::<u32>().is_ok()
                }))
        {
            return Err(format!("{name}: укажите числовую версию X.Y.Z"));
        }
    }
    if !selection.tag.is_empty() && !super::stable_tag(&selection.tag) {
        return Err("Тег ComfyUI должен иметь вид vX.Y.Z".into());
    }
    Ok(())
}
pub async fn base_python(r: &Request, ctx: &Context, allow_install: bool) -> Result<PathBuf> {
    validate(&r.components)?;
    if r.cuda && !super::diagnostics::hardware(ctx).await.1 {
        return Err("Для CUDA 13.0 требуется совместимая NVIDIA и драйвер".into());
    }
    if r.components.python.as_os_str().is_empty() {
        return super::components::ensure(ctx, allow_install, true).await;
    }
    super::components::validate_python(&r.components.python, ctx).await?;
    if platform::git_path().is_none() {
        if !allow_install {
            (ctx.output)(Event::Missing("Git".into(), true));
            return Err("Требуется Git".into());
        }
        super::components::ensure_git(ctx).await?;
    }
    Ok(r.components.python.clone())
}
pub async fn install_torch_from(r: &Request, source: &UpdatePackages, ctx: &Context) -> Result<()> {
    let profile = if r.cuda { "cu130" } else { "cpu" };
    let version = platform::run(
        platform::python(&r.root),
        &[
            "-I",
            "-B",
            "-c",
            "import sys; print(f'cp{sys.version_info.major}{sys.version_info.minor}')",
        ],
        &r.root,
        ctx,
        Duration::from_secs(30),
    )
    .await?;
    let suffix = format!("-{version}-{version}-win_amd64.whl");
    let indexes = if matches!(source, UpdatePackages::Wheels(_)) {
        None
    } else {
        Some(torch_indexes(profile).await?)
    };
    let temp = tempfile::tempdir_in(r.root.join(".git")).map_err(platform::err)?;
    let links = temp.path().join("pytorch.html");
    let mut args = super::packages::index_arguments(source)?;
    let requirements;
    if let Some(indexes) = &indexes {
        let (names, html) = torch_plan(indexes, &suffix, profile, &r.components.torch)?;
        requirements = names;
        std::fs::write(&links, html).map_err(platform::err)?;
        args.extend([
            "--find-links",
            links.to_str().ok_or("Недопустимый путь к списку PyTorch")?,
        ]);
    } else {
        let version = version_numbers(&r.components.torch)
            .and_then(compatible_torch_versions)
            .ok_or("Для локального набора укажите версию PyTorch X.Y.Z")?;
        requirements = ["torch", "torchvision", "torchaudio"]
            .into_iter()
            .zip(version)
            .map(|(name, [a, b, c])| format!("{name}=={a}.{b}.{c}+{profile}"))
            .collect();
    }
    args.extend(requirements.iter().map(String::as_str));
    super::packages::install(
        &r.root,
        &args,
        None,
        source,
        Some(profile),
        &format!("Установка PyTorch ({profile})"),
        ctx,
    )
    .await
}
pub async fn verify(root: &Path, r: &Request, ctx: &Context) -> Result<()> {
    let profile = if r.cuda {
        "torch.cuda.is_available() and torch.version.cuda.startswith('13.0')"
    } else {
        "torch.version.cuda is None"
    };
    let script = format!(
        "import torch,torchvision,torchaudio,sys; assert {profile}, 'incompatible torch profile'; assert not sys.argv[1] or torch.__version__.split('+')[0]==sys.argv[1], 'torch version changed'"
    );
    platform::run(
        platform::python(root),
        &["-I", "-B", "-c", &script, &r.components.torch],
        root,
        ctx,
        Duration::from_secs(90),
    )
    .await?;
    super::inspect(root, ctx).await
}

pub async fn preview(r: &mut Request, install: bool, ctx: &Context) -> Result<String> {
    validate(&r.components)?;
    let base = if r.components.python.as_os_str().is_empty() {
        super::components::find_python(ctx).await?
    } else {
        super::components::validate_python(&r.components.python, ctx).await?;
        Some(r.components.python.clone())
    };
    let version = if let Some(path) = base {
        let v = platform::run(
            &path,
            &[
                "-I",
                "-B",
                "-c",
                "import platform; print(platform.python_version())",
            ],
            &std::env::temp_dir(),
            ctx,
            Duration::from_secs(30),
        )
        .await?;
        r.components.python = path;
        v.trim().to_owned()
    } else {
        platform::PRIVATE_PYTHON_VERSION.to_owned()
    };
    let abi = format!("cp{}", version.split('.').take(2).collect::<String>());
    let client = reqwest::Client::builder()
        .user_agent("SmartLauncher/3")
        .timeout(Duration::from_secs(45))
        .build()
        .map_err(platform::err)?;
    let index = if r.cuda { "cu130" } else { "cpu" };
    let suffix = format!("-{abi}-{abi}-win_amd64.whl");
    let mut unverified = false;
    match torch_indexes(index).await {
        Ok(indexes) => {
            let (names, _) = torch_plan(&indexes, &suffix, index, &r.components.torch)?;
            r.components.torch = names[0]
                .split_once("==")
                .unwrap()
                .1
                .split('+')
                .next()
                .unwrap()
                .into();
        }
        Err(_) if install && (!r.components.torch.is_empty() || abi == "cp314") => {
            if r.components.torch.is_empty() {
                r.components.torch = "2.14.1".into();
            }
            unverified = true;
        }
        Err(e) => return Err(e),
    }
    if install {
        if r.components.tag.is_empty() {
            let info = client
                .get("https://api.github.com/repos/Comfy-Org/ComfyUI/releases/latest")
                .send()
                .await
                .map_err(platform::err)?
                .error_for_status()
                .map_err(platform::err)?
                .text()
                .await
                .map_err(platform::err)?;
            let tag = info
                .split_once("\"tag_name\"")
                .and_then(|(_, rest)| rest.split('"').nth(1))
                .filter(|s| super::stable_tag(s))
                .ok_or("Стабильный тег не найден")?;
            r.components.tag = tag.into();
        }
        let manifest = if r.components.skip_manager {
            "requirements.txt"
        } else {
            "manager_requirements.txt"
        };
        client
            .head(format!(
                "https://raw.githubusercontent.com/Comfy-Org/ComfyUI/{}/{manifest}",
                r.components.tag
            ))
            .send()
            .await
            .map_err(platform::err)?
            .error_for_status()
            .map_err(platform::err)?;
    }
    Ok(format!(
        "Python {version} · PyTorch {} ({index}) · ComfyUI {}. {}{}",
        r.components.torch,
        if install {
            r.components.tag.as_str()
        } else {
            "текущая ревизия"
        },
        if install {
            "Будут созданы репозиторий и venv."
        } else {
            "Будет сохранена резервная копия и заново создан venv."
        },
        if unverified {
            " Индекс PyTorch недоступен. При сбое можно продолжить с доверенными .whl."
        } else {
            ""
        },
    ))
}

async fn torch_indexes(profile: &str) -> Result<[String; 3]> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .user_agent("SmartLauncher/3")
        .timeout(Duration::from_secs(25))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(platform::err)?;
    let get = |package: &str| {
        let request = client.get(format!(
            "https://download.pytorch.org/whl/{profile}/{package}/"
        ));
        async move {
            let result = async { request.send().await?.error_for_status()?.text().await }.await;
            result.map_err(|e: reqwest::Error| {
                format!("Источник PyTorch недоступен: {}", e.without_url())
            })
        }
    };
    let (torch, vision, audio) =
        tokio::try_join!(get("torch"), get("torchvision"), get("torchaudio"))?;
    Ok([torch, vision, audio])
}

fn version_numbers(version: &str) -> Option<[u32; 3]> {
    let numbers = version
        .split('.')
        .map(str::parse::<u32>)
        .collect::<std::result::Result<Vec<_>, _>>()
        .ok()?;
    numbers.try_into().ok()
}

fn compatible_torch_versions(version: [u32; 3]) -> Option<[[u32; 3]; 3]> {
    let [major, minor, patch] = version;
    if major != 2 {
        return None;
    }
    // TorchAudio 2.11 uses the stable LibTorch ABI and supports later Torch 2.x.
    let audio = if minor >= 11 { [2, 11, 0] } else { version };
    Some([version, [0, minor.checked_add(15)?, patch], audio])
}

fn torch_plan(
    indexes: &[String; 3],
    suffix: &str,
    profile: &str,
    requested: &str,
) -> Result<(Vec<String>, String)> {
    use std::collections::BTreeMap;
    let parse = |text: &str, name: &str| {
        let prefix = format!("{name}-");
        text.split("<a href=\"")
            .skip(1)
            .filter_map(|link| {
                let (address, attrs) = link.split_once('"')?;
                let url = reqwest::Url::parse(address).ok()?;
                let file = url.path_segments()?.next_back()?;
                let build = file.strip_prefix(&prefix)?.strip_suffix(suffix)?;
                let (v, p) = build.split_once("%2B").or_else(|| build.split_once('+'))?;
                let version = version_numbers(v)?;
                let digest = url.fragment()?.strip_prefix("sha256=")?;
                if p != profile
                    || url.scheme() != "https"
                    || !matches!(
                        url.host_str(),
                        Some("download.pytorch.org" | "download-r2.pytorch.org")
                    )
                    || url.port().is_some()
                    || !url.username().is_empty()
                    || url.password().is_some()
                    || url.query().is_some()
                    || digest.len() != 64
                    || !digest.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    return None;
                }
                let metadata = attrs
                    .split('>')
                    .next()?
                    .split("data-core-metadata=\"sha256=")
                    .nth(1)
                    .and_then(|v| v.split('"').next())
                    .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()));
                let metadata = metadata.map_or(String::new(), |sha| {
                    format!(" data-core-metadata=\"sha256={sha}\"")
                });
                Some((
                    version,
                    (
                        format!("{name}=={v}+{p}"),
                        format!("<a href=\"{url}\"{metadata}>{file}</a>\n"),
                    ),
                ))
            })
            .collect::<BTreeMap<_, _>>()
    };
    let torch = parse(&indexes[0], "torch");
    let vision = parse(&indexes[1], "torchvision");
    let audio = parse(&indexes[2], "torchaudio");
    for (&[major, minor, patch], base) in torch.iter().rev() {
        if !requested.is_empty() && requested != format!("{major}.{minor}.{patch}") {
            continue;
        }
        let Some([_, vision_version, audio_version]) =
            compatible_torch_versions([major, minor, patch])
        else {
            continue;
        };
        let Some(image) = vision.get(&vision_version) else {
            continue;
        };
        let Some(sound) = audio.get(&audio_version) else {
            continue;
        };
        return Ok((
            [base, image, sound]
                .map(|(requirement, _)| requirement.clone())
                .to_vec(),
            format!("<!doctype html>\n{}{}{}", base.1, image.1, sound.1),
        ));
    }
    Err("В официальном индексе нет полного набора Windows wheels PyTorch с SHA-256 для выбранной версии и профиля".into())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stable_windows_wheel_matches_python_and_requested_version() {
        let wheel = |name| {
            format!(
                "<a href=\"https://download-r2.pytorch.org/{name}%2Bcpu-cp314-cp314-win_amd64.whl#sha256={}\">{name}</a>",
                "a".repeat(64)
            )
        };
        let indexes = [
            format!("{}{}", wheel("torch-2.15.0"), wheel("torch-2.14.1")),
            wheel("torchvision-0.29.1"),
            wheel("torchaudio-2.11.0"),
        ];
        let suffix = "-cp314-cp314-win_amd64.whl";
        assert_eq!(
            torch_plan(&indexes, suffix, "cpu", "").unwrap().0[0],
            "torch==2.14.1+cpu"
        );
        assert!(torch_plan(&indexes, suffix, "cpu", "2.15.0").is_err());
    }
}
