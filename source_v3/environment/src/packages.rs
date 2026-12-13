use launcher_contracts::{Context, Event, Result, UpdatePackages};
use reqwest::Url;
use serde_json::Value;
use std::{fs, path::Path, time::Duration};

const PYPI: &str = "https://pypi.org/simple";
const TENCENT: &str = "https://mirrors.cloud.tencent.com/pypi/simple";
const SECURITY_CONSTRAINTS: &str = "filelock>=4.3.0\nsetuptools>=84.1.0\n";

pub fn validate(source: &UpdatePackages, ctx: &Context) -> Result<()> {
    let label = match source {
        UpdatePackages::Configured => "Официальный PyPI",
        UpdatePackages::Tencent => "Зеркало PyPI Tencent",
        UpdatePackages::Wheels(dir) => {
            if !dir.is_absolute() || dir.to_str().is_none() {
                return Err("Укажите полный путь к папке с .whl".into());
            }
            let mut entries = fs::read_dir(dir)
                .map_err(|e| format!("Не удалось открыть папку с пакетами: {e}"))?;
            if !entries.any(|entry| {
                entry.is_ok_and(|e| {
                    e.path()
                        .extension()
                        .is_some_and(|s| s.eq_ignore_ascii_case("whl"))
                        && e.path().is_file()
                })
            }) {
                return Err("В выбранной папке нет файлов .whl".into());
            }
            if !dir.join("SHA256SUMS").is_file() {
                return Err("Выберите доверенный набор .whl с манифестом SHA256SUMS".into());
            }
            "Локальные пакеты .whl без обращения к индексу pip"
        }
    };
    (ctx.output)(Event::Log("Источник пакетов".into(), label.into()));
    Ok(())
}

pub(super) fn arguments<'a>(source: &'a UpdatePackages, manifest: &'a str) -> Result<Vec<&'a str>> {
    let mut args = vec!["-r", manifest];
    args.extend(index_arguments(source)?);
    Ok(args)
}

pub(super) fn index_arguments(source: &UpdatePackages) -> Result<Vec<&str>> {
    let mut args = Vec::new();
    match source {
        UpdatePackages::Configured => args.extend(["--index-url", PYPI]),
        UpdatePackages::Tencent => args.extend(["--index-url", TENCENT]),
        UpdatePackages::Wheels(dir) => args.extend([
            "--no-index",
            "--only-binary=:all:",
            "--find-links",
            dir.to_str().ok_or("Недопустимый путь к пакетам")?,
        ]),
    }
    Ok(args)
}

pub(super) async fn install(
    root: &Path,
    args: &[&str],
    manifest: Option<&str>,
    source: &UpdatePackages,
    torch_profile: Option<&str>,
    stage: &str,
    ctx: &Context,
) -> Result<()> {
    let temp = tempfile::tempdir_in(root.join(".git")).map_err(platform::err)?;
    let report = temp.path().join("packages.json");
    let constraints = temp.path().join("constraints.txt");
    fs::write(&constraints, SECURITY_CONSTRAINTS).map_err(platform::err)?;
    let path_arg = |p: &Path| {
        p.to_str()
            .map(str::to_owned)
            .ok_or("Недопустимый путь к пакетам")
    };
    let report_arg = path_arg(&report)?;
    let constraints_arg = path_arg(&constraints)?;
    let mut resolve = args.to_vec();
    let safe_manifest = temp.path().join("requirements.txt");
    let safe_manifest_arg = path_arg(&safe_manifest)?;
    if let Some(name) = manifest {
        platform::reject_reparse(&root.join(name))?;
        let body = fs::read_to_string(root.join(name)).map_err(platform::err)?;
        // Official manifests use PEP 508 names, specifiers and environment markers.
        // Disallow source directives, includes, editable requirements and direct references.
        for line in body.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            if !line.is_empty()
                && (!line.as_bytes()[0].is_ascii_alphanumeric()
                    || line.contains(['@', ':', '/', '\\', '$'])
                    || line.split(';').next().is_some_and(|s| s.contains("--")))
            {
                return Err(format!("Недопустимый источник или параметр в {name}"));
            }
        }
        fs::write(&safe_manifest, body).map_err(platform::err)?;
        resolve.extend(arguments(source, &safe_manifest_arg)?);
    }
    resolve.extend(["--dry-run", "--report", &report_arg, "-c", &constraints_arg]);
    let offline = matches!(source, UpdatePackages::Wheels(_));
    platform::pip_install(
        root,
        &resolve,
        format!("{stage} · проверка пакетов"),
        ctx,
        offline,
    )
    .await?;
    let data: Value =
        serde_json::from_slice(&fs::read(report).map_err(platform::err)?).map_err(platform::err)?;
    let entries = data["install"].as_array().ok_or("Некорректный отчёт pip")?;
    let mut locked = String::new();
    let client = reqwest::Client::builder()
        .https_only(true)
        .user_agent("SmartLauncher/3")
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(platform::err)?;
    let wheelhouse = match source {
        UpdatePackages::Wheels(dir) => {
            let dir = dir.canonicalize().map_err(platform::err)?;
            let sums = dir.join("SHA256SUMS");
            platform::reject_reparse(&sums)?;
            Some((dir, fs::read_to_string(sums).map_err(platform::err)?))
        }
        _ => None,
    };
    for item in entries {
        ctx.check()?;
        let name = item["metadata"]["name"]
            .as_str()
            .ok_or("В отчёте pip нет имени пакета")?;
        let version = item["metadata"]["version"]
            .as_str()
            .ok_or("В отчёте pip нет версии")?;
        if !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            || !version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+!-_.".contains(&b))
        {
            return Err("Недопустимое имя или версия в отчёте pip".into());
        }
        let url = item["download_info"]["url"]
            .as_str()
            .and_then(|v| Url::parse(v).ok())
            .filter(|u| {
                u.username().is_empty()
                    && u.password().is_none()
                    && u.query().is_none()
                    && u.fragment().is_none()
                    && u.port().is_none()
            })
            .ok_or("Недопустимый URL пакета")?;
        let file = url
            .path_segments()
            .and_then(|mut segments| segments.next_back())
            .filter(|f| f.ends_with(".whl"))
            .ok_or("Разрешены только пакеты .whl")?;
        let torch = matches!(
            name.to_ascii_lowercase().as_str(),
            "torch" | "torchvision" | "torchaudio"
        );
        if let Some(profile) = torch_profile.filter(|_| torch) {
            if version.split_once('+').map(|(_, v)| v) != Some(profile) {
                return Err(format!(
                    "Пакет {name} не соответствует профилю PyTorch {profile}"
                ));
            }
        }
        let index_hash = item["download_info"]["archive_info"]["hashes"]["sha256"].as_str();
        let digest = if let Some((dir, sums)) = &wheelhouse {
            let file = url
                .to_file_path()
                .map_err(|_| "Пакет находится вне папки .whl")?;
            platform::reject_reparse(&file)?;
            let file = file.canonicalize().map_err(platform::err)?;
            if file.parent() != Some(dir.as_path()) {
                return Err("Пакет находится вне папки .whl".into());
            }
            let file = file
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or("Недопустимый файл .whl")?;
            sums.lines()
                .find_map(|line| {
                    let (digest, name) = line.split_once(' ')?;
                    (name.trim_start().trim_start_matches('*') == file).then_some(digest)
                })
                .ok_or_else(|| format!("Нет SHA-256 для {file}"))?
                .to_owned()
        } else {
            if url.scheme() != "https" {
                return Err("Источник пакета не использует HTTPS".into());
            }
            match url.host_str() {
                Some("download.pytorch.org" | "download-r2.pytorch.org")
                    if torch_profile.is_some() =>
                {
                    index_hash
                        .ok_or("В официальном индексе PyTorch отсутствует SHA-256")?
                        .to_owned()
                }
                Some("files.pythonhosted.org") if !(torch && torch_profile.is_some()) => index_hash
                    .ok_or("В официальном индексе PyPI отсутствует SHA-256")?
                    .to_owned(),
                Some("mirrors.cloud.tencent.com")
                    if matches!(source, UpdatePackages::Tencent)
                        && !(torch && torch_profile.is_some()) =>
                {
                    let metadata: Value = client
                        .get(format!("https://pypi.org/pypi/{name}/{version}/json"))
                        .send()
                        .await
                        .map_err(|e| format!("Проверка SHA-256 PyPI: {}", e.without_url()))?
                        .error_for_status()
                        .map_err(|e| format!("Проверка SHA-256 PyPI: {}", e.without_url()))?
                        .json()
                        .await
                        .map_err(platform::err)?;
                    metadata["urls"]
                        .as_array()
                        .and_then(|v| v.iter().find(|row| row["filename"] == file))
                        .and_then(|row| row["digests"]["sha256"].as_str())
                        .ok_or("У PyPI нет SHA-256 для пакета зеркала")?
                        .to_owned()
                }
                _ => return Err(format!("Источник пакета {name} не разрешён")),
            }
        };
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("Недопустимый SHA-256 для {name}"));
        }
        locked.push_str(&format!("{name} @ {url} --hash=sha256:{digest}\n"));
    }
    if locked.is_empty() {
        return Ok(());
    }
    let lock = temp.path().join("verified.txt");
    fs::write(&lock, locked).map_err(platform::err)?;
    platform::pip_install(
        root,
        &[
            "--no-index",
            "--no-deps",
            "--require-hashes",
            "-r",
            &path_arg(&lock)?,
        ],
        stage,
        ctx,
        offline,
    )
    .await
}

pub fn update_error(source: &UpdatePackages, error: String) -> String {
    let message = error.to_ascii_lowercase();
    let cause = if message.contains("10053") && message.contains("connection") {
        "Windows прервала соединение pip (10053)"
    } else if [
        "connection broken",
        "connectionerror",
        "read timed out",
        "failed to establish a new connection",
        "temporary failure in name resolution",
        "getaddrinfo failed",
    ]
    .iter()
    .any(|needle| message.contains(needle))
    {
        "Не удалось загрузить пакеты из-за ошибки сети"
    } else if matches!(source, UpdatePackages::Wheels(_))
        && message.contains("no matching distribution")
    {
        return format!(
            "ERROR: В папке нет подходящего пакета для этой версии Python. Подробности в событиях.\n{error}"
        );
    } else {
        return error;
    };
    format!(
        "ERROR: {cause}. Проверьте обновления снова и выберите другой источник пакетов.\n{error}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sources_apply_to_both_manifests() {
        for name in ["requirements.txt", "manager_requirements.txt"] {
            assert_eq!(
                arguments(&UpdatePackages::Configured, name).unwrap(),
                ["-r", name, "--index-url", PYPI]
            );
            let folder = r"D:\Мои пакеты";
            let wheels = UpdatePackages::Wheels(folder.into());
            assert_eq!(
                arguments(&wheels, name).unwrap(),
                [
                    "-r",
                    name,
                    "--no-index",
                    "--only-binary=:all:",
                    "--find-links",
                    folder
                ]
            );
            assert_eq!(
                arguments(&UpdatePackages::Tencent, name).unwrap(),
                [
                    "-r",
                    name,
                    "--index-url",
                    "https://mirrors.cloud.tencent.com/pypi/simple"
                ]
            );
        }
    }

    #[test]
    fn connection_failure_takes_precedence_over_empty_index() {
        let missing = "ERROR: No matching distribution found for pkg";
        let network = format!("ConnectionAbortedError(10053)\n{missing}");
        let result = update_error(&UpdatePackages::Configured, network.clone());
        assert!(result.starts_with("ERROR: Windows") && result.ends_with(&network));
        assert_eq!(
            update_error(&UpdatePackages::Configured, missing.into()),
            missing
        );
        assert!(
            update_error(&UpdatePackages::Wheels("w".into()), missing.into())
                .starts_with("ERROR: В папке")
        );
    }

    #[tokio::test]
    async fn wheelhouse_checks_hash_before_pip_installs() {
        use sha2::{Digest, Sha256};
        use std::{io::Write, sync::Arc};
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        std::fs::create_dir(root.join(".git")).unwrap();
        let wheels = root.join("wheels");
        std::fs::create_dir(&wheels).unwrap();
        let filename = "stage_fixture-1.0-py3-none-any.whl";
        let path = wheels.join(filename);
        let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        for (name, body) in [
            ("stage_fixture.py", "value = 7\n"),
            (
                "stage_fixture-1.0.dist-info/METADATA",
                "Metadata-Version: 2.1\nName: stage-fixture\nVersion: 1.0\n",
            ),
            (
                "stage_fixture-1.0.dist-info/WHEEL",
                "Wheel-Version: 1.0\nRoot-Is-Purelib: true\nTag: py3-none-any\n",
            ),
            (
                "stage_fixture-1.0.dist-info/RECORD",
                "stage_fixture.py,,\nstage_fixture-1.0.dist-info/METADATA,,\nstage_fixture-1.0.dist-info/WHEEL,,\nstage_fixture-1.0.dist-info/RECORD,,\n",
            ),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        let (_tx, cancel) = tokio::sync::watch::channel(false);
        let ctx = Context {
            cancel,
            output: Arc::new(|_| {}),
        };
        platform::run(
            "python",
            &["-I", "-m", "venv", "venv"],
            root,
            &ctx,
            Duration::from_secs(60),
        )
        .await
        .unwrap();
        let pip_config = root.join("venv/pip.ini");
        let ignored_config = "[install]\nrequire-hashes = true\n";
        fs::write(&pip_config, ignored_config).unwrap();
        let source = UpdatePackages::Wheels(wheels.clone());
        fs::write(root.join("requirements.txt"), "stage-fixture==1.0\n").unwrap();
        let sums = wheels.join("SHA256SUMS");
        fs::write(&sums, format!("{}  {filename}\n", "0".repeat(64))).unwrap();
        let install_wheel = || {
            install(
                root,
                &[],
                Some("requirements.txt"),
                &source,
                None,
                "Wheel fixture",
                &ctx,
            )
        };
        let error = install_wheel().await.unwrap_err();
        assert!(error.to_ascii_lowercase().contains("hash"), "{error}");
        let digest = Sha256::digest(fs::read(path).unwrap());
        fs::write(&sums, format!("{digest:x}  {filename}\n")).unwrap();
        install_wheel().await.unwrap();
        assert_eq!(fs::read_to_string(pip_config).unwrap(), ignored_config);
        platform::run(
            platform::python(root),
            &[
                "-I",
                "-c",
                "import stage_fixture; assert stage_fixture.value == 7",
            ],
            root,
            &ctx,
            Duration::from_secs(30),
        )
        .await
        .unwrap();
    }
}
