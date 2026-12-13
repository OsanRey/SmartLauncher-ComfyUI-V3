use super::*;
pub(super) async fn resolve(c: &Client, u: Url, t: &Tokens) -> Result<Vec<Candidate>> {
    let segments = u
        .path_segments()
        .ok_or("Нет пути репозитория")?
        .filter(|s| !s.is_empty())
        .map(decode)
        .collect::<Result<Vec<_>>>()?;
    let (repo, rest) = match segments.as_slice() {
        [_, b, ..] if !matches!(b.as_str(), "tree" | "blob" | "resolve") => {
            (&segments[..2], &segments[2..])
        }
        [_, ..] => (&segments[..1], &segments[1..]),
        _ => return Err("Укажите репозиторий Hugging Face".into()),
    };
    let (rev, filter, one) = match rest {
        [] => ("main", String::new(), false),
        [kind, rev, path @ ..] if matches!(kind.as_str(), "tree" | "blob" | "resolve") => {
            (rev.as_str(), path.join("/"), kind != "tree")
        }
        _ => return Err("Неизвестный формат ссылки Hugging Face".into()),
    };
    let mut api = Url::parse("https://huggingface.co").unwrap();
    api.path_segments_mut()
        .unwrap()
        .extend(["api", "models"])
        .extend(repo)
        .extend(["revision", rev]);
    api.set_query(Some("blobs=true"));
    let data = json(c, api, t).await?;
    candidates(&data, repo, &filter, one)
}
fn candidates(
    data: &serde_json::Value,
    repo: &[String],
    filter: &str,
    one: bool,
) -> Result<Vec<Candidate>> {
    let commit = data["sha"].as_str().ok_or("В ответе нет ревизии")?;
    let mut files = vec![];
    for item in data["siblings"].as_array().ok_or("В ответе нет файлов")? {
        let path = item["rfilename"].as_str().ok_or("В ответе нет имени")?;
        if one && path != filter
            || !one && !filter.is_empty() && !path.starts_with(&format!("{filter}/"))
        {
            continue;
        }
        let mut link = Url::parse("https://huggingface.co").unwrap();
        link.path_segments_mut()
            .unwrap()
            .extend(repo)
            .extend(["resolve", commit])
            .extend(path.split('/'));
        files.push(Candidate {
            name: filename(path.rsplit('/').next().unwrap())?,
            label: path.into(),
            url: link.into(),
            bytes: item["size"].as_u64(),
            sha256: item["lfs"]["sha256"].as_str().map(str::to_owned),
            category: Some(suggested_folder(path).into()),
        });
    }
    Ok(files)
}
fn suggested_folder(repo_path: &str) -> &'static str {
    // rfilename is relative to the repository even for tree and blob links.
    for dir in repo_path.rsplit('/').skip(1) {
        if let Some((_, folder)) = CATEGORIES
            .iter()
            .find(|(_, folder)| !folder.is_empty() && folder.eq_ignore_ascii_case(dir))
        {
            return folder;
        }
        match dir.to_ascii_lowercase().as_str() {
            "unet" | "transformer" => return "diffusion_models",
            "clip" | "text_encoder" | "text_encoder_2" | "text_encoder_3" => return "text_encoders",
            "lora" => return "loras",
            "embedding" => return "embeddings",
            _ => {}
        }
    }
    // Each selection starts with its own suggestion, including unclassified files.
    "checkpoints"
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn suggestions_follow_each_files_parent_directories() {
        let paths = [
            ("split_files/VAE/weights.bin", "vae"),
            ("split_files/text_encoders/weights.bin", "text_encoders"),
            ("versions/unet/weights.bin", "diffusion_models"),
            ("versions/text_encoder_2/weights.bin", "text_encoders"),
            ("loras/archive/controlnet/weights.bin", "controlnet"),
            ("not_loras/weights.bin", "checkpoints"),
            ("vae", "checkpoints"),
        ];
        let files: Vec<_> = paths
            .iter()
            .map(|(p, _)| serde_json::json!({"rfilename":p}))
            .collect();
        let data = serde_json::json!({"sha":"test", "siblings": files});
        let items = candidates(&data, &["owner".into(), "repo".into()], "", false).unwrap();
        assert_eq!(items.len(), paths.len());
        for (item, (path, folder)) in items.iter().zip(paths) {
            assert_eq!(item.label, path);
            assert_eq!(item.category.as_deref(), Some(folder));
        }
    }
    #[test]
    fn file_and_tree_pin_commit_and_encode_names() {
        let data = serde_json::json!({"sha":"abc123","siblings":[{"rfilename":"loras/my #1.bin","size":24,"lfs":{"sha256":"abc"}},{"rfilename":"README.md","size":6}]});
        let repo = ["owner".into(), "name".into()];
        for (filter, one) in [("loras", false), ("loras/my #1.bin", true)] {
            let items = candidates(&data, &repo, filter, one).unwrap();
            assert_eq!(items.len(), 1);
            assert_eq!(
                items[0].url,
                "https://huggingface.co/owner/name/resolve/abc123/loras/my%20%231.bin"
            );
            assert_eq!(items[0].category.as_deref(), Some("loras"));
        }
    }
}
