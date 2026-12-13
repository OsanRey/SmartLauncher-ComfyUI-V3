use super::*;
use std::time::Duration;

pub(super) async fn reconfigure(r: &Request, ctx: &Context) -> Result<()> {
    environment::local_venv(&r.root)?;
    let base = environment::configuration::base_python(r, ctx, false).await?;
    if base.canonicalize().map_err(err)?.starts_with(
        r.root
            .join("venv")
            .canonicalize()
            .unwrap_or_else(|_| r.root.join("venv")),
    ) {
        return Err("Выберите базовый Python вне venv".into());
    }
    let head = git(&r.root, &["rev-parse", "HEAD"], ctx).await?;
    environment::packages::validate(&r.update_packages, ctx)?;
    cleanup(&r.root.join(STAGE));
    snapshot(&r.root, &head, &head, ctx).await?;
    let result = async {
        ctx.check()?;
        let live = r.root.join("venv");
        if live.exists() {
            fs::remove_dir_all(&live).map_err(err)?;
        }
        ctx.progress("Создание venv выбранным Python");
        platform::run(
            base,
            &["-I", "-m", "venv", "venv"],
            &r.root,
            ctx,
            Duration::from_secs(300),
        )
        .await?;
        environment::configuration::install_torch_from(r, &r.update_packages, ctx).await?;
        environment::manifests_from(&r.root, r.manager_enabled, &r.update_packages, ctx).await?;
        environment::configuration::verify(&r.root, r, ctx).await?;
        ctx.check()
    }
    .await;
    finish_transaction(&r.root, result, ctx).await?;
    (ctx.output)(Event::Attached(r.root.clone(), Some(r.manager_enabled)));
    Ok(())
}
