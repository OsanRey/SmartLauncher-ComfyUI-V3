use launcher_contracts::{Context, Event, Result};
use std::{fs, os::windows::fs::MetadataExt, path::Path};

fn shared(root: &Path, name: &str) -> bool {
    let path = root.join(name);
    fs::symlink_metadata(&path).is_ok_and(|m| m.file_attributes() & 0x400 != 0) && path.is_dir()
}

pub(super) async fn check(root: &Path, ctx: &Context) -> Result<()> {
    // The branch header also detects a truncated prefix in platform's bounded output.
    let status = platform::git(
        root,
        &[
            "-c",
            "core.quotePath=false",
            "status",
            "--porcelain=v2",
            "--branch",
            "--no-renames",
            "--untracked-files=no",
        ],
        ctx,
    )
    .await?;
    if !status.starts_with("# branch.oid ") {
        return Err("Неполный статус Git. Проверьте git status --short".into());
    }
    let models = shared(root, "models");
    let nodes = shared(root, "custom_nodes");
    let mut blocked = Vec::new();
    let mut skipped = 0;
    for line in status.lines().filter(|l| !l.starts_with("# ")) {
        let fields: Vec<_> = line.splitn(9, ' ').collect();
        let ["1", xy, sub, _, _, _, oid, _, path] = fields.as_slice() else {
            blocked.push(line.to_owned());
            continue;
        };
        // Git reports files behind a directory link as unstaged deletions.
        // The separate revision diff still vetoes any change under these paths.
        if *xy == ".D"
            && *sub == "N..."
            && ((models && path.starts_with("models/"))
                || (nodes && path.starts_with("custom_nodes/"))
                || (*path == "output/_output_images_will_be_put_here"
                    && *oid == "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391"))
        {
            skipped += 1;
        } else {
            blocked.push(format!("{xy} {path}"));
        }
    }
    if !blocked.is_empty() {
        return Err(format!(
            "Есть локальные изменения Git ({}): {}. Список в событиях.\n{}\nПроверьте git status --short, git diff и git diff --cached. Сохраните правки в отдельной ветке или временно уберите нужные файлы через git stash push -- <пути>. После обновления примените git stash apply и проверьте результат.",
            blocked.len(),
            blocked[0],
            blocked.join("\n")
        ));
    }
    if skipped > 0 {
        (ctx.output)(Event::Log(
            "Git".into(),
            format!(
                "Удаления за ссылками models/custom_nodes или пустой маркер output: {skipped}. Локальная структура сохраняется."
            ),
        ));
    }
    Ok(())
}
