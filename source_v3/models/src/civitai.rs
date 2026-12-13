use super::*;
pub(super) async fn resolve(c: &Client, u: Url, t: &Tokens) -> Result<Vec<Candidate>> {
    let p: Vec<_> = u.path().trim_matches('/').split('/').collect();
    let version = u
        .query_pairs()
        .find(|(k, _)| k == "modelVersionId")
        .map(|(_, v)| v.into_owned());
    let (endpoint, id) = match p.as_slice() {
        ["models", id, ..] => version
            .as_deref()
            .map_or(("models", *id), |v| ("model-versions", v)),
        ["api", "v1", "models", id] => ("models", *id),
        ["api", "v1", "model-versions", id] | ["api", "download", "models", id] => {
            ("model-versions", *id)
        }
        _ => return Err("Укажите модель или версию Civitai".into()),
    };
    let id = id
        .parse::<u64>()
        .map_err(|_| "Неверный идентификатор Civitai")?;
    let data = json(
        c,
        url(&format!("https://civitai.com/api/v1/{endpoint}/{id}"))?,
        t,
    )
    .await?;
    candidates(&data, &u)
}
fn candidates(data: &serde_json::Value, u: &Url) -> Result<Vec<Candidate>> {
    let download = u.path().starts_with("/api/download/");
    let category = match data["type"]
        .as_str()
        .or(data["model"]["type"].as_str())
        .unwrap_or("")
        .to_lowercase()
        .as_str()
    {
        "checkpoint" => Some("checkpoints"),
        "lora" | "locon" | "dora" => Some("loras"),
        "textualinversion" => Some("embeddings"),
        "controlnet" => Some("controlnet"),
        "vae" => Some("vae"),
        "upscaler" => Some("upscale_models"),
        _ => None,
    };
    let versions = data["modelVersions"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(std::slice::from_ref(data));
    let mut files = vec![];
    for version in versions {
        for f in version["files"].as_array().into_iter().flatten() {
            let name = filename(f["name"].as_str().ok_or("Нет имени файла")?)?;
            let link = url(f["downloadUrl"].as_str().ok_or("Нет адреса файла")?)?;
            if download
                && u.query_pairs().any(|(k, v)| {
                    matches!(k.as_ref(), "type" | "format" | "size" | "fp")
                        && !link.query_pairs().any(|(a, b)| a == k && b == v)
                        && !(if k == "type" {
                            &f["type"]
                        } else {
                            &f["metadata"][k.as_ref()]
                        })
                        .as_str()
                        .is_some_and(|s| s.eq_ignore_ascii_case(v.as_ref()))
                })
            {
                continue;
            }
            files.push(Candidate {
                label: format!("{} · {name}", version["name"].as_str().unwrap_or("")),
                name,
                url: link.into(),
                bytes: f["sizeKB"].as_f64().map(|v| (v * 1024.).round() as u64),
                sha256: f["hashes"]["SHA256"].as_str().map(str::to_owned),
                category: category.map(str::to_owned),
            });
        }
    }
    Ok(files)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selects_file_from_version_and_preserves_metadata() {
        let data = serde_json::json!({"model":{"type":"LORA"},"name":"v2","files":[
 {"name":"full.bin","downloadUrl":"https://civitai.com/api/download/models/4?size=full","sizeKB":3},
 {"name":"tiny.bin","downloadUrl":"https://civitai.com/api/download/models/4?size=pruned","sizeKB":1,"hashes":{"SHA256":"abc"}}]});
        let link = url("https://civitai.com/api/download/models/4?size=pruned").unwrap();
        let items = candidates(&data, &link).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "tiny.bin");
        assert_eq!(items[0].category.as_deref(), Some("loras"));
        assert_eq!(items[0].bytes, Some(1024));
        assert_eq!(items[0].sha256.as_deref(), Some("abc"));
    }
}
