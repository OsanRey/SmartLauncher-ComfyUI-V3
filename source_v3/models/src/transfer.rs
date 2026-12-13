use super::*;
use launcher_contracts::{Activity, ActivityState, CANCELLED, Context, Measurement};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, Write},
    os::windows::{ffi::OsStrExt, io::AsRawHandle},
    time::Instant,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, GetDiskFreeSpaceExW, GetFileInformationByHandle, MoveFileW,
};

fn identity(file: &File) -> Result<(u32, u32, u32)> {
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok((
        info.dwVolumeSerialNumber,
        info.nFileIndexHigh,
        info.nFileIndexLow,
    ))
}

enum Failure {
    Network(String),
    Stop(String),
}
#[derive(Default, Serialize, Deserialize)]
struct Resume {
    validator: Option<String>,
    sha256: Option<String>,
}
impl From<String> for Failure {
    fn from(s: String) -> Self {
        Self::Stop(s)
    }
}
impl From<std::io::Error> for Failure {
    fn from(e: std::io::Error) -> Self {
        Self::Stop(e.to_string())
    }
}
fn wide(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}
fn space(dir: &Path, need: u64) -> Result<u64> {
    let mut available = 0;
    if unsafe {
        GetDiskFreeSpaceExW(
            wide(dir).as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err("Не удалось проверить свободное место".into());
    }
    if available < need {
        return Err("Недостаточно свободного места".into());
    }
    Ok(available)
}
pub(super) async fn download(
    c: &Client,
    t: &Tokens,
    file: &Candidate,
    dir: &Path,
    stage: &Path,
    mut ctx: Context,
) -> Result<()> {
    filename(&file.name)?;
    super::queue::safe_stage(dir, stage)?;
    if stage.parent() != Some(dir) || !stage.is_dir() {
        return Err("Временная папка загрузки недоступна".into());
    }
    let target = dir.join(&file.name);
    for attempt in 1..=3 {
        ctx.check()?;
        if target.try_exists().map_err(io)? {
            // A crash can happen after the atomic rename and before the queue commit.
            if !stage.join("payload.part").exists() {
                let receipt: Option<(u32, u32, u32)> = load(&stage.join("publish.json"))?;
                if receipt.is_some()
                    && File::open(&target).ok().and_then(|f| identity(&f).ok()) == receipt
                {
                    return Ok(());
                }
            }
            return Err("Файл с таким именем уже существует".into());
        }
        let mut signal = ctx.cancel.clone();
        let result = tokio::select! {biased; _=signal.changed()=>return Err(CANCELLED.into()), result=once(c,t,file,stage,&target,&mut ctx)=>result};
        match result {
            Ok(()) => return Ok(()),
            Err(Failure::Stop(e)) => return Err(e),
            Err(Failure::Network(e)) if attempt == 3 => return Err(e),
            Err(Failure::Network(_)) => {
                let mut a = Activity::new(format!("Повтор {}/3", attempt + 1));
                a.state = ActivityState::Retrying;
                ctx.activity(a);
                tokio::select! {_=signal.changed()=>return Err(CANCELLED.into()),_=tokio::time::sleep(Duration::from_secs(attempt))=>{}}
            }
        }
    }
    unreachable!()
}
async fn once(
    c: &Client,
    t: &Tokens,
    item: &Candidate,
    stage: &Path,
    target: &Path,
    ctx: &mut Context,
) -> std::result::Result<(), Failure> {
    let partial = stage.join("payload.part");
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&partial)?;
    let validator = stage.join("validator.json");
    let previous: Resume = load(&validator)?;
    let mut offset = file.metadata()?.len();
    let u = url(&item.url)?;
    let mut request = auth(c.get(u.clone()), &u, t);
    if offset > 0
        && (previous.validator.is_some() || previous.sha256.is_some() || item.sha256.is_some())
    {
        request = request.header("range", format!("bytes={offset}-"));
        if let Some(tag) = &previous.validator {
            request = request.header("if-range", tag)
        }
    } else {
        offset = 0
    }
    let mut response = request
        .send()
        .await
        .map_err(|_| Failure::Network("Ошибка соединения".into()))?;
    let s = response.status();
    if s.as_u16() == 416 && offset > 0 {
        file.set_len(0)?;
        return Err(Failure::Network("Сервер отклонил диапазон".into()));
    }
    if s.is_server_error() || matches!(s.as_u16(), 408 | 429) {
        return Err(Failure::Network(status(s)));
    }
    if !s.is_success() {
        return Err(status(s).into());
    }
    let response_hash = if s.as_u16() == 200 {
        direct::checksum(response.headers())?
    } else {
        previous.sha256
    };
    let mut total = response.content_length();
    if s.as_u16() == 206 {
        let range = response
            .headers()
            .get("content-range")
            .and_then(|h| h.to_str().ok())
            .and_then(|v| v.strip_prefix("bytes "))
            .and_then(|v| v.split_once('/'))
            .and_then(|(bounds, n)| {
                let (a, b) = bounds.split_once('-')?;
                Some((
                    a.parse::<u64>().ok()?,
                    b.parse::<u64>().ok()?,
                    n.parse::<u64>().ok()?,
                ))
            });
        let Some((start, end, n)) = range else {
            return Err("Неверный Content-Range".to_string().into());
        };
        if start != offset
            || end.checked_add(1) != Some(n)
            || start > end
            || total.is_some_and(|len| len != n - start)
        {
            return Err("Неверный диапазон ответа".to_string().into());
        }
        total = Some(n);
        file.seek(std::io::SeekFrom::Start(offset))?;
    } else if s.as_u16() == 200 {
        offset = 0;
        file.set_len(0)?;
    } else {
        return Err(status(s).into());
    }
    let tag = response
        .headers()
        .get("etag")
        .and_then(|h| h.to_str().ok())
        .filter(|v| v.starts_with('"'))
        .or_else(|| {
            response
                .headers()
                .get("last-modified")
                .and_then(|h| h.to_str().ok())
        })
        .map(str::to_owned);
    let tag = if s.as_u16() == 206 {
        if let (Some(old), Some(new)) = (&previous.validator, &tag)
            && old != new
        {
            file.set_len(0)?;
            return Err(Failure::Network("Файл изменился на сервере".into()));
        }
        tag.or(previous.validator)
    } else {
        tag
    };
    save(
        &validator,
        &Resume {
            validator: tag,
            sha256: response_hash.clone(),
        },
    )?;
    let mut budget = space(
        stage,
        total
            .or(item.bytes)
            .unwrap_or_default()
            .saturating_sub(offset),
    )?;
    let start = Instant::now();
    let mut done = offset;
    let mut refresh = tokio::time::interval(Duration::from_millis(200));
    refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let report = |done| {
        let elapsed = start.elapsed().as_secs_f64();
        let mut a = Activity::new("Загрузка модели");
        a.measurement = Some(Measurement::Bytes {
            done,
            total: total.or(item.bytes),
            per_second: (elapsed > 0.1).then(|| ((done - offset) as f64 / elapsed) as u64),
        });
        ctx.activity(a)
    };
    report(done);
    loop {
        let chunk = tokio::select! {
            chunk = response.chunk() => chunk.map_err(|_| Failure::Network("Передача прервана".into()))?,
            _ = refresh.tick() => { report(done); continue; }
        };
        let Some(chunk) = chunk else { break };
        ctx.check()?;
        if total.is_none() {
            let size = chunk.len() as u64;
            if budget < size {
                budget = space(stage, size)?
            }
            budget -= size;
        }
        file.write_all(&chunk)?;
        done += chunk.len() as u64;
    }
    report(done);
    if total.is_some_and(|n| n != done) {
        return Err(Failure::Network("Получен неполный файл".into()));
    }
    file.sync_all()?;
    if let Some(expected) = item.sha256.as_ref().or(response_hash.as_ref()) {
        ctx.progress("Проверка SHA-256");
        file.rewind()?;
        let mut digest = Sha256::new();
        let mut buf = vec![0; 256 * 1024];
        loop {
            ctx.check()?;
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            digest.update(&buf[..n]);
            tokio::task::yield_now().await
        }
        if !format!("{:x}", digest.finalize()).eq_ignore_ascii_case(expected) {
            file.set_len(0)?;
            return Err("Не совпала контрольная сумма SHA-256".to_string().into());
        }
    }
    ctx.check()?;
    save(&stage.join("publish.json"), &Some(identity(&file)?))?;
    drop(file);
    // MoveFileW never replaces an existing destination, including across launcher profiles.
    if unsafe { MoveFileW(wide(&partial).as_ptr(), wide(target).as_ptr()) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}
