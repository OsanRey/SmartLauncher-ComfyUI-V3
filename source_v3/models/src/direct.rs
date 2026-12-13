use super::*;
use base64::Engine;
pub(super) fn checksum(headers: &reqwest::header::HeaderMap) -> Result<Option<String>> {
    for key in ["repr-digest", "content-digest", "digest"] {
        let Some(value) = headers.get(key).and_then(|v| v.to_str().ok()) else {
            continue;
        };
        for field in value.split(',') {
            let Some((alg, digest)) = field.trim().split_once('=') else {
                continue;
            };
            if alg.eq_ignore_ascii_case("sha-256") {
                let raw = base64::engine::general_purpose::STANDARD
                    .decode(digest.trim().trim_matches(':'))
                    .map_err(|_| "Неверный SHA-256 в заголовке HTTP")?;
                if raw.len() != 32 {
                    return Err("Неверная длина SHA-256 в заголовке HTTP".into());
                }
                return Ok(Some(raw.iter().map(|b| format!("{b:02x}")).collect()));
            }
        }
    }
    Ok(None)
}
pub(super) async fn resolve(c: &Client, u: Url, t: &Tokens) -> Result<Vec<Candidate>> {
    let mut r = auth(c.head(u.clone()), &u, t)
        .send()
        .await
        .map_err(|_| "Нет ответа от сервера")?;
    if matches!(r.status().as_u16(), 405 | 501) {
        r = auth(c.get(u.clone()), &u, t)
            .send()
            .await
            .map_err(|_| "Нет ответа от сервера")?
    }
    if !r.status().is_success() {
        return Err(status(r.status()));
    }
    let disposition = r
        .headers()
        .get("content-disposition")
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");
    let mut name = None;
    for part in disposition.split(';').map(str::trim) {
        if let Some(s) = part.strip_prefix("filename*=UTF-8''") {
            name = Some(decode(s)?);
            break;
        }
        if let Some(s) = part.strip_prefix("filename=") {
            name = Some(s.trim_matches('"').into())
        }
    }
    let name = filename(&name.unwrap_or(decode(u.path().rsplit('/').next().unwrap_or(""))?))?;
    Ok(vec![Candidate {
        label: name.clone(),
        name,
        bytes: r
            .headers()
            .get("content-length")
            .and_then(|h| h.to_str().ok()?.parse().ok()),
        url: u.into(),
        sha256: checksum(r.headers())?,
        category: None,
    }])
}
