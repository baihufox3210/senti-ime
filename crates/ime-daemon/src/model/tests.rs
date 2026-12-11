use super::*;
use ime_predictor::NullModel;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "senti-daemon-model-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    fn model(&self, name: &str, body: &str) -> PathBuf {
        let p = self.0.join(name);
        std::fs::write(&p, body).unwrap();
        p
    }

    fn choice(&self) -> PathBuf {
        self.0.join("config").join(CHOICE_FILE)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn fake_loader() -> Loader {
    Box::new(|path, _| match std::fs::read_to_string(path) {
        Ok(body) if body != "bad" => {
            Ok((Box::new(NullModel) as Box<dyn LanguageModel>, "CPU".into()))
        }
        _ => Err("壞掉的模型".into()),
    })
}

fn ctl(dir: &Scratch, fixed: Option<PathBuf>, default: Option<PathBuf>) -> ModelCtl {
    ModelCtl::with_defaults(
        fixed,
        dir.choice(),
        LoadOptions::default(),
        fake_loader(),
        Box::new(move || default.clone()),
    )
}

fn path_of(c: &ModelCtl) -> String {
    c.info().path
}

#[test]
fn the_saved_choice_wins_over_the_default_and_falls_back_when_gone() {
    let dir = Scratch::new();
    let default = dir.model("model.gguf", "ok");
    let mine = dir.model("mine.gguf", "ok");
    std::fs::create_dir_all(dir.choice().parent().unwrap()).unwrap();
    std::fs::write(dir.choice(), format!("{}\n", mine.display())).unwrap();

    let c = ctl(&dir, None, Some(default.clone()));
    assert!(c.load().is_some());
    assert_eq!(path_of(&c), mine.display().to_string());
    assert_eq!(c.info().state, ModelState::Ready);
    assert!(c.available());

    std::fs::remove_file(&mine).unwrap();
    let c = ctl(&dir, None, Some(default.clone()));
    assert!(c.load().is_some());
    assert_eq!(path_of(&c), default.display().to_string());
}

#[test]
fn a_missing_model_is_reported_as_failed() {
    let dir = Scratch::new();
    let c = ctl(&dir, None, None);
    assert!(c.load().is_none());
    let info = c.info();
    assert_eq!(info.state, ModelState::Failed);
    assert!(!info.error.is_empty());
    assert!(!c.available());
}

#[test]
fn requests_are_validated() {
    let dir = Scratch::new();
    let txt = dir.model("notes.txt", "ok");
    let c = ctl(&dir, None, None);
    assert!(c.request("models/a.gguf").is_err());
    assert!(c.request(&txt.display().to_string()).is_err());
    assert!(
        c.request(&dir.0.join("gone.gguf").display().to_string())
            .is_err()
    );
    assert!(!c.has_pending());

    let fixed = ctl(&dir, Some(dir.model("fixed.gguf", "ok")), None);
    let other = dir.model("other.gguf", "ok");
    assert!(fixed.request(&other.display().to_string()).is_err());
    assert!(fixed.info().locked);
}

#[test]
fn a_switch_shows_loading_then_persists_once_loaded() {
    let dir = Scratch::new();
    let default = dir.model("model.gguf", "ok");
    let next = dir.model("next.gguf", "ok");
    let c = ctl(&dir, None, Some(default));
    c.load().unwrap();

    c.request(&next.display().to_string()).unwrap();
    assert_eq!(c.info().state, ModelState::Loading);
    assert_eq!(path_of(&c), next.display().to_string());
    assert!(!dir.choice().exists());

    let mut source = Reloader(Arc::new(c));
    assert!(source.reload().is_some());
    let c = &source.0;
    assert_eq!(c.info().state, ModelState::Ready);
    assert_eq!(path_of(c), next.display().to_string());
    assert_eq!(
        std::fs::read_to_string(dir.choice()).unwrap().trim(),
        next.display().to_string()
    );
    assert!(source.reload().is_none());
}

#[test]
fn a_failed_switch_keeps_the_running_model_and_choice() {
    let dir = Scratch::new();
    let default = dir.model("model.gguf", "ok");
    let bad = dir.model("bad.gguf", "bad");
    let c = ctl(&dir, None, Some(default.clone()));
    c.load().unwrap();

    c.request(&bad.display().to_string()).unwrap();
    assert!(c.load().is_none());
    let info = c.info();
    assert_eq!(info.state, ModelState::Ready);
    assert_eq!(info.path, default.display().to_string());
    assert!(info.error.contains("bad.gguf"));
    assert!(!dir.choice().exists());
}

#[test]
fn switching_back_to_the_default_forgets_the_choice() {
    let dir = Scratch::new();
    let default = dir.model("model.gguf", "ok");
    let mine = dir.model("mine.gguf", "ok");
    let c = ctl(&dir, None, Some(default.clone()));
    c.request(&mine.display().to_string()).unwrap();
    c.load().unwrap();
    assert!(dir.choice().exists());

    c.request("").unwrap();
    c.load().unwrap();
    assert!(!dir.choice().exists());
    assert_eq!(path_of(&c), default.display().to_string());
}

#[test]
fn only_a_loaded_model_goes_idle() {
    let dir = Scratch::new();
    let c = ctl(&dir, None, Some(dir.model("model.gguf", "ok")));
    assert!(!c.unloaded());
    c.load().unwrap();
    assert!(c.unloaded());
    assert_eq!(c.info().state, ModelState::Idle);
    assert!(!c.unloaded());
}
