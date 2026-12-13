use launcher_contracts::*;
use std::{fs, path::Path, process::Command, sync::Arc};
use updates::Updates;

fn run(root: &Path, program: &str, args: &[&str]) {
    assert!(
        Command::new(program)
            .args(args)
            .current_dir(root)
            .status()
            .unwrap()
            .success()
    );
}

// These wheels let pip create a real isolated venv with no network or multi-GB downloads.
const WHEELS: &str = r#"
from pathlib import Path
import hashlib, zipfile
base=Path('wheels')
base.mkdir()
for name, release in [('torch','2.14.1+cpu'), ('torchvision','0.29.1+cpu'),
                      ('torchaudio','2.11.0+cpu'), ('comfyui_frontend_package','1.0.0')]:
    metadata=f'{name}-{release}.dist-info'
    with zipfile.ZipFile(base/f'{name}-{release}-py3-none-any.whl','w') as archive:
        files={
            f'{name}/__init__.py': f"__version__='{release}'\nclass version: cuda=None\n",
            f'{metadata}/METADATA':f'Metadata-Version: 2.1\nName: {name}\nVersion: {release}\n',
            f'{metadata}/WHEEL':'Wheel-Version: 1.0\nRoot-Is-Purelib: true\nTag: py3-none-any\n',
        }
        files[f'{metadata}/RECORD']=''.join(f'{path},,\n' for path in [*files,f'{metadata}/RECORD'])
        for path,content in files.items(): archive.writestr(path,content)
(base/'SHA256SUMS').write_text(''.join(f'{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.name}\n' for p in base.glob('*.whl')))
"#;

#[tokio::test]
async fn component_change_and_diagnosis() {
    let Some(root) = std::env::var_os("STAGE7_COMPONENT_FIXTURE") else {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        run(root, "python", &["-I", "-c", WHEELS]);
        let result = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "component_change_and_diagnosis", "--nocapture"])
            .env("STAGE7_COMPONENT_FIXTURE", root)
            .status()
            .unwrap();
        assert!(result.success());
        return;
    };
    let root = std::path::PathBuf::from(root);
    fs::create_dir(root.join("comfy")).unwrap();
    fs::write(root.join("main.py"), "").unwrap();
    fs::write(
        root.join("requirements.txt"),
        "comfyui_frontend_package==1.0.0",
    )
    .unwrap();
    run(&root, "git", &["init", "--quiet"]);
    run(&root, "git", &["add", "main.py", "requirements.txt"]);
    run(
        &root,
        "git",
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@localhost",
            "commit",
            "-qm",
            "fixture",
        ],
    );
    for folder in ["models", "custom_nodes", "user", "workflows"] {
        fs::create_dir(root.join(folder)).unwrap();
        fs::write(root.join(folder).join("keep"), folder).unwrap();
    }
    let (_tx, cancel) = tokio::sync::watch::channel(false);
    let ctx = Context {
        cancel,
        output: Arc::new(|_| {}),
    };
    let request = Request {
        root: root.clone(),
        update_packages: UpdatePackages::Wheels(root.join("wheels")),
        components: ComponentSelection {
            torch: "2.14.1".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    Updates
        .execute("reconfigure", request.clone(), ctx.clone())
        .await
        .unwrap();
    let fingerprint = r#"
import hashlib,pathlib,sys
h=hashlib.sha256()
for p in sorted(pathlib.Path.cwd().rglob('*')):
    st=p.stat()
    h.update(str(p).encode())
    h.update(str(st.st_mtime_ns).encode())
    if p.is_file(): h.update(p.read_bytes())
print(h.hexdigest())
"#;
    let digest = || {
        Command::new("python")
            .args(["-I", "-B", "-c", fingerprint])
            .current_dir(&root)
            .output()
            .unwrap()
            .stdout
    };
    let before = digest();
    let (report, ok) = environment::diagnostics::report(&root, &ctx).await;
    assert!(ok, "{report}");
    assert!(report.contains("PyTorch 2.14.1+cpu"));
    assert_eq!(
        before,
        digest(),
        "diagnosis changed fixture contents or timestamps"
    );
    let mut invalid = request;
    invalid.components.torch = "0.0.1".into();
    let error = Updates
        .execute("reconfigure", invalid, ctx.clone())
        .await
        .unwrap_err();
    assert!(error.contains("Рабочая версия восстановлена"), "{error}");
    assert!(environment::diagnostics::report(&root, &ctx).await.1);
    for folder in ["models", "custom_nodes", "user", "workflows"] {
        assert_eq!(
            fs::read_to_string(root.join(folder).join("keep")).unwrap(),
            folder
        );
    }
    assert!(!updates::pending(&root));
}
