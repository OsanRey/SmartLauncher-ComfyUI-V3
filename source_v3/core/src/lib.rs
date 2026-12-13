use launcher_contracts::*;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;
pub struct Kernel {
    routes: HashMap<&'static str, Arc<dyn Module>>,
    active: Arc<Mutex<Option<watch::Sender<bool>>>>,
    sink: Sink,
}
impl Kernel {
    pub fn new(sink: Sink) -> Self {
        Self {
            routes: HashMap::new(),
            active: Default::default(),
            sink,
        }
    }
    pub fn register(&mut self, module: Arc<dyn Module>) -> Result<()> {
        if module
            .commands()
            .iter()
            .any(|k| self.routes.contains_key(k))
        {
            return Err("Повторная команда".into());
        }
        for &k in module.commands() {
            self.routes.insert(k, module.clone());
        }
        Ok(())
    }
    pub fn cancel(&self) {
        if let Some(tx) = self.active.lock().unwrap().as_ref() {
            tx.send_replace(true);
        }
    }
    pub fn busy(&self) -> bool {
        self.active.lock().unwrap().is_some()
    }
    pub fn start(&self, cmd: &str, req: Request) -> Result<tokio::task::JoinHandle<()>> {
        let (&key, module) = self.routes.get_key_value(cmd).ok_or("Модуль недоступен")?;
        let mut active = self.active.lock().unwrap();
        if active.is_some() {
            return Err("Дождитесь завершения текущей операции".into());
        }
        let (tx, cancel) = watch::channel(false);
        *active = Some(tx);
        let slot = self.active.clone();
        let output = self.sink.clone();
        let module = module.clone();
        Ok(tokio::spawn(async move {
            let ctx = Context {
                output: output.clone(),
                cancel,
            };
            let result = tokio::spawn(async move { module.execute(key, req, ctx).await })
                .await
                .unwrap_or_else(|e| Err(format!("Ошибка обработчика: {e}")));
            *slot.lock().unwrap() = None;
            (output)(Event::Finished(key.into(), result));
        }))
    }
}
