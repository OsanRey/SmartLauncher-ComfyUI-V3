mod civitai;
mod credentials;
mod direct;
mod huggingface;
pub mod queue;
mod transfer;

use launcher_contracts::Result;
use reqwest::{Client, RequestBuilder, Url};
use serde::{Deserialize, Serialize};
use std::{
    io::{BufReader, BufWriter, Write},
    path::Path,
    time::Duration,
};

pub const CATEGORIES: &[(&str, &str)] = &[
    ("Checkpoint", "checkpoints"),
    ("Diffusion Model", "diffusion_models"),
    ("LoRA", "loras"),
    ("VAE", "vae"),
    ("ControlNet", "controlnet"),
    ("Text Encoder", "text_encoders"),
    ("CLIP Vision", "clip_vision"),
    ("Upscale Model", "upscale_models"),
    ("Embedding", "embeddings"),
    ("Другая папка", ""),
];

pub fn destination(root: &Path, category: usize, custom: &Path) -> Result<std::path::PathBuf> {
    let (_, folder) = CATEGORIES.get(category).ok_or("Выберите категорию")?;
    if folder.is_empty() {
        if !custom.is_absolute() || !custom.is_dir() {
            return Err("Выберите существующую папку".into());
        }
        return Ok(custom.to_owned());
    }
    Ok(root.join("models").join(folder))
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Tokens {
    pub civitai: String,
    pub huggingface: String,
}

pub fn load<T: serde::de::DeserializeOwned + Default>(path: &Path) -> Result<T> {
    match std::fs::File::open(path) {
        Ok(f) => serde_json::from_reader(BufReader::new(f))
            .map_err(|_| "Повреждён файл профиля загрузчика".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e.to_string()),
    }
}
pub fn save(path: &Path, value: &impl Serialize) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().ok_or("Нет каталога профиля")?)
        .map_err(io)?;
    let mut buffer = BufWriter::new(&mut tmp);
    serde_json::to_writer(&mut buffer, value).map_err(io)?;
    buffer.flush().map_err(io)?;
    drop(buffer);
    tmp.as_file().sync_all().map_err(io)?;
    tmp.persist(path).map_err(io)?;
    Ok(())
}
fn io(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Candidate {
    pub name: String,
    pub label: String,
    pub url: String,
    pub bytes: Option<u64>,
    pub sha256: Option<String>,
    pub category: Option<String>,
}
fn filename(name: &str) -> Result<String> {
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_uppercase();
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name
            .chars()
            .any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c))
        || matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        || ["COM", "LPT"].iter().any(|p| {
            stem.strip_prefix(p)
                .is_some_and(|s| s.chars().count() == 1 && "0123456789¹²³".contains(s))
        })
    {
        return Err("Недопустимое имя файла".into());
    }
    Ok(name.into())
}
fn url(s: &str) -> Result<Url> {
    let u = Url::parse(s).map_err(|_| "Неверный URL")?;
    if !matches!(u.scheme(), "http" | "https")
        || !u.username().is_empty()
        || u.password().is_some()
        || u.host_str().is_none()
    {
        return Err("Требуется HTTP(S)-ссылка без логина и пароля".into());
    }
    Ok(u)
}
pub fn client() -> Result<Client> {
    Client::builder()
        .user_agent("SmartLauncher/3")
        .referer(false)
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(45))
        .redirect(reqwest::redirect::Policy::custom(|a| {
            if a.previous().len() >= 10
                || a.previous()
                    .last()
                    .is_some_and(|u| u.scheme() == "https" && a.url().scheme() != "https")
            {
                a.stop()
            } else {
                a.follow()
            }
        }))
        .build()
        .map_err(|_| "Не удалось создать HTTP-клиент".into())
}
fn auth(r: RequestBuilder, u: &Url, t: &Tokens) -> RequestBuilder {
    let token = match (u.scheme(), u.host_str(), u.port()) {
        ("https", Some("civitai.com" | "www.civitai.com"), None) => &t.civitai,
        ("https", Some("huggingface.co"), None) => &t.huggingface,
        _ => return r,
    };
    if token.trim().is_empty() {
        r
    } else {
        r.bearer_auth(token.trim())
    }
}
fn status(s: reqwest::StatusCode) -> String {
    match s.as_u16() {
        401 => "Требуется действующий API-токен".into(),
        403 => "Доступ запрещён. Проверьте права токена и условия доступа к модели".into(),
        _ => format!("Сервер вернул HTTP {s}"),
    }
}
async fn json(c: &Client, u: Url, t: &Tokens) -> Result<serde_json::Value> {
    let r = auth(c.get(u.clone()), &u, t)
        .send()
        .await
        .map_err(|_| "Сервис недоступен")?;
    if !r.status().is_success() {
        return Err(status(r.status()));
    }
    r.json().await.map_err(|_| "Неверный ответ API".into())
}
fn decode(s: &str) -> Result<String> {
    percent_encoding::percent_decode_str(s)
        .decode_utf8()
        .map(|s| s.into_owned())
        .map_err(|_| "Некорректное имя в URL".into())
}
pub async fn resolve(c: &Client, link: &str, t: &Tokens) -> Result<Vec<Candidate>> {
    let u = url(link.trim())?;
    let files = match u.host_str() {
        Some("civitai.com" | "www.civitai.com" | "civitai.red") => {
            civitai::resolve(c, u, t).await?
        }
        Some("huggingface.co" | "www.huggingface.co") => huggingface::resolve(c, u, t).await?,
        _ => direct::resolve(c, u, t).await?,
    };
    if files.is_empty() {
        return Err("В ответе сервиса нет доступных файлов".into());
    }
    Ok(files)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scoped_credentials_and_safe_errors() {
        let client = client().unwrap();
        let tokens = Tokens {
            civitai: "test-c".into(),
            huggingface: "test-h".into(),
        };
        for (host, expected) in [
            ("https://civitai.com", Some("Bearer test-c")),
            ("https://huggingface.co", Some("Bearer test-h")),
            ("http://huggingface.co", None),
            ("https://huggingface.co.example.org", None),
            ("https://huggingface.co:444", None),
        ] {
            let u = url(host).unwrap();
            let req = auth(client.get(u.clone()), &u, &tokens).build().unwrap();
            assert_eq!(
                req.headers()
                    .get("authorization")
                    .map(|v| v.to_str().unwrap()),
                expected
            );
        }
        assert!(status(reqwest::StatusCode::UNAUTHORIZED).contains("токен"));
        assert!(status(reqwest::StatusCode::FORBIDDEN).contains("права"));
        for unsafe_name in [
            "../bad",
            "bad:stream",
            "CON.txt",
            "LPT²",
            "dir\\file",
            "trailing.",
        ] {
            assert!(filename(unsafe_name).is_err(), "{unsafe_name}")
        }
    }
}
