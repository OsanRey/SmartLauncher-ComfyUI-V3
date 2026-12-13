use std::{future::Future, path::PathBuf, pin::Pin, sync::Arc};
use tokio::sync::watch;

pub type Result<T> = std::result::Result<T, String>;
pub type Task = Pin<Box<dyn Future<Output = Result<()>> + Send>>;
pub type Sink = Arc<dyn Fn(Event) + Send + Sync>;
#[derive(Clone, Debug)]
pub struct ConsoleLine {
    pub text: String,
    pub replace_id: Option<u64>,
}
#[derive(Clone, Debug)]
pub enum ManagerStatus {
    Unsupported,
    Unavailable(String),
    Ready(String),
}
pub const CANCELLED: &str = "Операция отменена";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityState {
    Working,
    Waiting,
    Retrying,
    Stopping,
}

#[derive(Clone, Debug)]
pub enum Measurement {
    Units {
        done: u64,
        total: u64,
    },
    Bytes {
        done: u64,
        total: Option<u64>,
        per_second: Option<u64>,
    },
}

impl Measurement {
    pub fn percent(&self) -> Option<u64> {
        let (done, total) = self.counts()?;
        Some((u128::from(done) * 100 / u128::from(total)) as u64)
    }
    pub fn fraction(&self) -> Option<f32> {
        let (done, total) = self.counts()?;
        Some((done as f64 / total as f64) as f32)
    }
    fn counts(&self) -> Option<(u64, u64)> {
        let (done, total) = match *self {
            Self::Units { done, total }
            | Self::Bytes {
                done,
                total: Some(total),
                ..
            } => (done, total),
            Self::Bytes { total: None, .. } => return None,
        };
        (total > 0 && done <= total).then_some((done, total))
    }

    pub fn remaining_seconds(&self) -> Option<u64> {
        match *self {
            Self::Bytes {
                done,
                total: Some(total),
                per_second: Some(rate),
            } if done <= total && rate > 0 => Some((total - done).div_ceil(rate)),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Activity {
    pub stage: String,
    pub detail: Option<String>,
    pub state: ActivityState,
    pub measurement: Option<Measurement>,
    pub can_cancel: bool,
}
impl Activity {
    pub fn new(stage: impl Into<String>) -> Self {
        Self {
            stage: stage.into(),
            detail: None,
            state: ActivityState::Working,
            measurement: None,
            can_cancel: true,
        }
    }
}
#[derive(Clone, Debug)]
pub enum Event {
    Log(String, String),
    Console(ConsoleLine),
    Progress(Activity),
    Ready(String),
    Attached(PathBuf, Option<bool>),
    Manager(ManagerStatus),
    Plan(String, String),
    Versions(String, Option<String>),
    Missing(String, bool),
    OfferMirror,
    Finished(String, Result<()>),
}
#[derive(Clone, Default)]
pub struct ComponentSelection {
    pub python: PathBuf,
    pub torch: String,
    pub tag: String,
    pub skip_manager: bool,
}
#[derive(Default, Clone)]
pub enum UpdatePackages {
    #[default]
    Configured,
    Tencent,
    Wheels(PathBuf),
}

#[derive(Default, Clone)]
pub struct Request {
    pub update_packages: UpdatePackages,
    pub root: PathBuf,
    pub port: u16,
    pub args: Vec<String>,
    pub cuda: bool,
    pub manager_enabled: bool,
    pub lan: bool,
    pub components: ComponentSelection,
    pub revision: String,
}
#[derive(Clone)]
pub struct Context {
    pub output: Sink,
    pub cancel: watch::Receiver<bool>,
}
impl Context {
    pub fn progress(&self, msg: impl Into<String>) {
        self.activity(Activity::new(msg))
    }
    pub fn activity(&self, activity: Activity) {
        (self.output)(Event::Progress(activity))
    }
    pub fn check(&self) -> Result<()> {
        if *self.cancel.borrow() {
            Err(CANCELLED.into())
        } else {
            Ok(())
        }
    }
}
pub trait Module: Send + Sync {
    fn commands(&self) -> &'static [&'static str];
    fn execute(&self, cmd: &'static str, request: Request, ctx: Context) -> Task;
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn percentages_and_estimates_require_real_totals_and_speed() {
        let measured = Measurement::Bytes {
            done: 33,
            total: Some(100),
            per_second: Some(10),
        };
        assert_eq!(measured.percent(), Some(33));
        assert_eq!(measured.remaining_seconds(), Some(7));
        let unknown = Measurement::Bytes {
            done: 33,
            total: None,
            per_second: Some(10),
        };
        assert_eq!(unknown.percent(), None);
        assert_eq!(unknown.remaining_seconds(), None);
        assert_eq!(Measurement::Units { done: 2, total: 1 }.fraction(), None);
        assert_eq!(
            Measurement::Units {
                done: u64::MAX - 1,
                total: u64::MAX
            }
            .percent(),
            Some(99)
        );
    }
}
