use launcher_contracts::*;
use std::time::Instant;

pub struct TransferRate {
    initial: u64,
    started: Instant,
}
impl TransferRate {
    pub fn new(initial: u64) -> Self {
        Self {
            initial,
            started: Instant::now(),
        }
    }
    pub fn sample(&self, done: u64, total: Option<u64>) -> Measurement {
        let elapsed = self.started.elapsed().as_secs_f64();
        let per_second = (elapsed >= 0.25 && done > self.initial)
            .then(|| ((done - self.initial) as f64 / elapsed) as u64);
        Measurement::Bytes {
            done,
            total: total.filter(|n| *n > 0 && *n >= done),
            per_second,
        }
    }
}

pub(crate) enum CommandProgress {
    Git,
    Probe,
    Pip {
        stage: String,
        phase: String,
        transfer: Option<(u64, TransferRate)>,
    },
}
impl CommandProgress {
    pub fn replaces_line(&self, line: &str) -> bool {
        matches!(self, Self::Pip { .. }) && pip_bytes(line.trim()).is_some()
    }
    pub fn pip(stage: String) -> Self {
        Self::Pip {
            stage,
            phase: String::new(),
            transfer: None,
        }
    }
    pub fn observe(&mut self, line: &str, ctx: &Context) {
        let line = line.trim();
        match self {
            Self::Probe => {}
            Self::Git => {
                if let Some(activity) = git_activity(line) {
                    ctx.activity(activity);
                }
            }
            Self::Pip {
                stage,
                phase,
                transfer,
            } => {
                if let Some((done, total)) = pip_bytes(line) {
                    let (previous, meter) =
                        transfer.get_or_insert_with(|| (done, TransferRate::new(done)));
                    if done < *previous {
                        *meter = TransferRate::new(done);
                    }
                    *previous = done;
                    let measurement = meter.sample(done, total);
                    ctx.activity(Activity {
                        detail: (!phase.is_empty()).then(|| phase.clone()),
                        measurement: Some(measurement),
                        ..Activity::new(stage.clone())
                    });
                } else if line.contains("Retrying (Retry(") {
                    ctx.activity(Activity {
                        detail: Some("pip потерял соединение и повторяет запрос".into()),
                        state: ActivityState::Retrying,
                        ..Activity::new(stage.clone())
                    });
                } else if let Some(package) = line
                    .strip_prefix("Downloading ")
                    .or_else(|| line.strip_prefix("Resuming download "))
                {
                    *transfer = None;
                    *phase = format!(
                        "Загрузка {}",
                        package.split_whitespace().next().unwrap_or("")
                    );
                    ctx.activity(Activity {
                        detail: Some(phase.clone()),
                        state: ActivityState::Waiting,
                        ..Activity::new(stage.clone())
                    });
                } else if line.starts_with("Collecting ")
                    || line.starts_with("Installing collected packages:")
                    || line.starts_with("Building wheel for ")
                    || line.starts_with("Preparing metadata")
                    || line.starts_with("Installing build dependencies")
                    || line.starts_with("Using cached ")
                {
                    *transfer = None;
                    let description = if line.starts_with("Installing collected packages:") {
                        "Установка загруженных пакетов".into()
                    } else if let Some(package) = line.strip_prefix("Collecting ") {
                        format!("Поиск {}", package.split_whitespace().next().unwrap_or(""))
                    } else if line.starts_with("Building wheel for ") {
                        "Сборка пакета Python".into()
                    } else if line.starts_with("Using cached ") {
                        "Использование пакета из кэша".into()
                    } else {
                        "Подготовка пакета Python".into()
                    };
                    *phase = description.clone();
                    ctx.activity(Activity {
                        detail: Some(description),
                        ..Activity::new(stage.clone())
                    });
                }
            }
        }
    }
}

fn pip_bytes(line: &str) -> Option<(u64, Option<u64>)> {
    let (done, total) = line.strip_prefix("Progress ")?.split_once(" of ")?;
    let total = total.parse::<u64>().ok()?;
    Some((done.parse().ok()?, (total > 0).then_some(total)))
}

fn git_activity(line: &str) -> Option<Activity> {
    let line = line.strip_prefix("remote: ").unwrap_or(line).trim_end();
    let (name, value) = line.split_once(':')?;
    let title = match name {
        "Counting objects" => "Подсчёт объектов Git",
        "Compressing objects" => "Сжатие объектов Git",
        "Receiving objects" => "Получение объектов Git",
        "Resolving deltas" => "Распаковка изменений Git",
        "Updating files" => "Обновление файлов Git",
        _ => return None,
    };
    let (_, counts) = value.split_once('(')?;
    let (counts, rest) = counts.split_once(')')?;
    let (done, total) = counts.split_once('/')?;
    let (done, total) = (done.parse::<u64>().ok()?, total.parse::<u64>().ok()?);
    if total == 0 || done > total {
        return None;
    }
    let detail = rest
        .trim_start_matches([',', ' '])
        .trim_end_matches(", done.")
        .trim_end_matches("done.")
        .trim();
    Some(Activity {
        detail: (!detail.is_empty()).then(|| detail.to_owned()),
        measurement: Some(Measurement::Units { done, total }),
        ..Activity::new(title)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn uses_actual_counts_and_rejects_unrelated_or_invalid_output() {
        let git = git_activity("Receiving objects:  37% (3/8), 1.20 MiB | 200.00 KiB/s\r").unwrap();
        assert_eq!(git.measurement.unwrap().fraction(), Some(0.375));
        assert!(git.detail.unwrap().contains("200.00 KiB/s"));
        assert!(git_activity("Receiving objects: 66% (3/0)").is_none());
        assert!(git_activity("server printed 99% of arbitrary text").is_none());
        assert_eq!(pip_bytes("Progress 12 of 30"), Some((12, Some(30))));
        assert_eq!(pip_bytes("Progress 12 of 0"), Some((12, None)));
        assert_eq!(pip_bytes("Progress 12 of 30 files"), None);
    }
}
