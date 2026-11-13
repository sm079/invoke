//! Executes plans: steps in order, programs from argument lists, jobs with
//! logs and progress, the terminal wrapper, per-tool limits and Stop.

mod output;
mod terminal;

use std::collections::HashMap;
use std::io::Write;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use invoke_core::Mode;
use invoke_core::history::{self, Record};
use invoke_core::plan::{Done, Plan, RunStep, Step};
use invoke_win::launch::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, Job};

pub use terminal::launch_terminal;

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Queued,
    Running,
    Done,
    Failed(String),
    Stopped,
}

impl Status {
    pub fn finished(&self) -> bool {
        matches!(self, Status::Done | Status::Failed(_) | Status::Stopped)
    }
}

#[derive(Debug, Clone)]
pub struct JobInfo {
    pub id: u64,
    pub name: String,
    pub title: String,
    pub input: String,
    pub status: Status,
    /// What's happening now, e.g. "yt-dlp" or "mkdir".
    pub step: String,
    /// 0.0–1.0 when known.
    pub progress: Option<f32>,
    pub count: u64,
    pub log: Option<PathBuf>,
    /// Last lines of output, for notices.
    pub tail: Vec<String>,
    pub done: Done,
    /// True if any step runs in the background (`mode = "job"`).
    pub background: bool,
    pub started: Instant,
}

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)] // events are short-lived
pub enum Event {
    Changed(JobInfo),
    Builtin { name: String, arg: String },
}

type SecretFn = dyn Fn(&str) -> Result<String, String> + Send + Sync;

struct Inner {
    data_dir: PathBuf,
    on_event: Box<dyn Fn(Event) + Send + Sync>,
    secret: Box<SecretFn>,
    jobs: Mutex<HashMap<u64, Arc<JobState>>>,
    next: AtomicU64,
    slots: Mutex<HashMap<String, u32>>,
    slot_freed: Condvar,
}

struct JobState {
    info: Mutex<JobInfo>,
    job_object: Mutex<Option<Arc<Job>>>,
    stop: AtomicBool,
}

#[derive(Clone)]
pub struct Runner {
    inner: Arc<Inner>,
}

impl Runner {
    pub fn new(
        data_dir: PathBuf,
        secret: impl Fn(&str) -> Result<String, String> + Send + Sync + 'static,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> Runner {
        Runner {
            inner: Arc::new(Inner {
                data_dir,
                on_event: Box::new(on_event),
                secret: Box::new(secret),
                jobs: Mutex::new(HashMap::new()),
                next: AtomicU64::new(1),
                slots: Mutex::new(HashMap::new()),
                slot_freed: Condvar::new(),
            }),
        }
    }

    /// Run a plan on its own thread. Returns the job id.
    pub fn start(&self, plan: Plan) -> u64 {
        let state = self.inner.new_job(&plan);
        let id = state.info.lock().unwrap().id;
        let inner = self.inner.clone();
        std::thread::Builder::new()
            .name(format!("invoke-job-{id}"))
            .spawn(move || {
                inner.execute(&plan, &state, false);
            })
            .expect("spawn job thread");
        id
    }

    /// Run a plan in this console and wait. Output goes straight to the
    /// terminal; returns the exit code.
    pub fn run_console(&self, plan: &Plan) -> i32 {
        let state = self.inner.new_job(plan);
        self.inner.execute(plan, &state, true)
    }

    pub fn stop(&self, id: u64) {
        let state = self.inner.jobs.lock().unwrap().get(&id).cloned();
        if let Some(state) = state {
            state.stop.store(true, Ordering::SeqCst);
            if let Some(job) = state.job_object.lock().unwrap().as_ref() {
                job.terminate();
            }
        }
    }

    pub fn jobs(&self) -> Vec<JobInfo> {
        let mut v: Vec<JobInfo> = self.inner.jobs.lock().unwrap().values().map(|s| s.info.lock().unwrap().clone()).collect();
        v.sort_by_key(|j| std::cmp::Reverse(j.id));
        v
    }

    pub fn log_dir(&self) -> PathBuf {
        self.inner.data_dir.join("logs")
    }
}

impl Inner {
    fn new_job(&self, plan: &Plan) -> Arc<JobState> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let background = plan.steps.iter().any(|s| matches!(s, Step::Run(r) if r.mode == Mode::Job));
        let info = JobInfo {
            id,
            name: plan.name.clone(),
            title: plan.title.clone(),
            input: plan.input.clone(),
            status: Status::Running,
            step: String::new(),
            progress: None,
            count: 0,
            log: None,
            tail: Vec::new(),
            done: plan.done.clone().unwrap_or_default(),
            background,
            started: Instant::now(),
        };
        let state = Arc::new(JobState { info: Mutex::new(info), job_object: Mutex::new(None), stop: AtomicBool::new(false) });
        let mut jobs = self.jobs.lock().unwrap();
        // Keep finished jobs around for a while, but not forever.
        if jobs.len() > 50 {
            let mut finished: Vec<u64> = jobs.iter().filter(|(_, s)| s.info.lock().unwrap().status.finished()).map(|(k, _)| *k).collect();
            finished.sort();
            for k in finished.iter().take(jobs.len() - 50) {
                jobs.remove(k);
            }
        }
        jobs.insert(id, state.clone());
        state
    }

    fn emit(&self, state: &JobState) {
        let info = state.info.lock().unwrap().clone();
        (self.on_event)(Event::Changed(info));
    }

    fn update(&self, state: &JobState, f: impl FnOnce(&mut JobInfo)) {
        f(&mut state.info.lock().unwrap());
        self.emit(state);
    }

    fn execute(&self, plan: &Plan, state: &JobState, console: bool) -> i32 {
        self.emit(state);
        let result = self.run_steps(plan, state, console);
        let (status, code) = match result {
            Ok(()) => (Status::Done, 0),
            Err(StepError::Stopped) => (Status::Stopped, 130),
            Err(StepError::Failed(m, code)) => (Status::Failed(m), code),
        };
        let ok = status == Status::Done;
        if console && let Status::Failed(m) = &status {
            eprintln!("invoke: {m}");
        }
        self.update(state, |i| {
            i.status = status;
            if ok && i.progress.is_some() {
                i.progress = Some(1.0);
            }
        });
        let here = plan.base_env.iter().find(|(k, _)| k == "INVOKE_HERE").map(|(_, v)| v.clone()).filter(|v| !v.is_empty());
        if plan.name != ">" {
            let _ = history::append(
                &self.data_dir,
                &Record { t: history::now(), name: plan.name.clone(), input: plan.input.clone(), here, ok: Some(ok) },
            );
        }
        code
    }

    fn run_steps(&self, plan: &Plan, state: &JobState, console: bool) -> Result<(), StepError> {
        let fail = |m: String| StepError::Failed(m, 1);
        for step in &plan.steps {
            if state.stop.load(Ordering::SeqCst) {
                return Err(StepError::Stopped);
            }
            match step {
                Step::Mkdir(p) => {
                    self.update(state, |i| i.step = "mkdir".into());
                    std::fs::create_dir_all(p).map_err(|e| fail(format!("Couldn't create {}: {e}", p.display())))?;
                }
                Step::Write { path, text, append } => {
                    self.update(state, |i| i.step = "write".into());
                    if let Some(parent) = path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let r = if *append {
                        std::fs::OpenOptions::new().create(true).append(true).open(path).and_then(|mut f| f.write_all(text.as_bytes()))
                    } else {
                        std::fs::write(path, text)
                    };
                    r.map_err(|e| fail(format!("Couldn't write {}: {e}", path.display())))?;
                }
                Step::Copy(text) => {
                    arboard::Clipboard::new()
                        .and_then(|mut c| c.set_text(text.clone()))
                        .map_err(|e| fail(format!("Couldn't copy to the clipboard: {e}")))?;
                }
                Step::Open { target, verb } => {
                    self.update(state, |i| i.step = "open".into());
                    invoke_win::launch::open(target, verb.as_deref()).map_err(fail)?;
                }
                Step::Confirm(_) => {}
                Step::Builtin { name, arg } => (self.on_event)(Event::Builtin { name: name.clone(), arg: arg.clone() }),
                Step::Shell { script, cwd } => {
                    let dir = existing_dir(cwd.as_deref(), &plan.default_dir);
                    if console {
                        let shell = terminal::shell_program();
                        let status = Command::new(&shell)
                            .args(["-NoLogo", "-NoProfile", "-ExecutionPolicy", "Bypass", "-EncodedCommand", &terminal::encode(script)])
                            .current_dir(&dir)
                            .status()
                            .map_err(|e| fail(format!("Couldn't start PowerShell: {e}")))?;
                        if !status.success() {
                            return Err(StepError::Failed(
                                format!("PowerShell exited with code {}", status.code().unwrap_or(1)),
                                status.code().unwrap_or(1),
                            ));
                        }
                    } else {
                        let env = self.process_env(plan, &[], &[])?;
                        terminal::launch_terminal(None, Some(script), &dir, &env, &plan.env_remove, &[], &self.data_dir).map_err(fail)?;
                    }
                }
                Step::Run(r) => self.run_program(plan, r, state, console)?,
            }
        }
        Ok(())
    }

    fn process_env(
        &self,
        plan: &Plan,
        step_env: &[(String, invoke_core::plan::Arg)],
        extra: &[(String, String)],
    ) -> Result<Vec<(String, String)>, StepError> {
        let mut env = plan.base_env.clone();
        for (k, a) in step_env {
            env.push((k.clone(), a.resolve(&*self.secret).map_err(|m| StepError::Failed(m, 1))?));
        }
        env.extend(extra.iter().cloned());
        Ok(env)
    }

    fn run_program(&self, plan: &Plan, r: &RunStep, state: &JobState, console: bool) -> Result<(), StepError> {
        let program = r.program.clone().map_err(|m| StepError::Failed(m, 127))?;
        let args: Vec<String> =
            r.all_args().map(|a| a.resolve(&*self.secret)).collect::<Result<_, _>>().map_err(|m| StepError::Failed(m, 1))?;
        let dir = existing_dir(r.cwd.as_deref(), &plan.default_dir);
        let mut extra = Vec::new();
        if let Some(json) = &r.params_json {
            let tmp = self.data_dir.join("tmp");
            let _ = std::fs::create_dir_all(&tmp);
            let file = tmp.join(format!("params-{}-{}.json", std::process::id(), state.info.lock().unwrap().id));
            if std::fs::write(&file, json).is_ok() {
                extra.push(("INVOKE_PARAMS_FILE".to_string(), file.to_string_lossy().to_string()));
            }
        }
        let env = self.process_env(plan, &r.env, &extra)?;
        self.update(state, |i| i.step = r.label.clone());

        let interactive_here = console && r.mode != Mode::Detached;
        if r.mode == Mode::Terminal && !console {
            return terminal::launch_terminal(Some((&program, &args)), None, &dir, &env, &plan.env_remove, &r.path_prepend, &self.data_dir)
                .map_err(|m| StepError::Failed(m, 1));
        }

        let mut cmd = Command::new(&program);
        cmd.args(&args).current_dir(&dir);
        apply_env(&mut cmd, &env, &plan.env_remove, &r.path_prepend);

        if r.mode == Mode::Detached {
            cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
            cmd.spawn().map_err(|e| StepError::Failed(spawn_error(&r.label, &program, e), 1))?;
            return Ok(());
        }

        // Per-tool limits: wait for a free slot.
        let _slot = match (&r.tool, r.parallel) {
            (Some(tool), Some(limit)) => Some(self.acquire(tool, limit, state)?),
            _ => None,
        };
        self.update(state, |i| i.status = Status::Running);

        if interactive_here {
            let mut child = cmd.spawn().map_err(|e| StepError::Failed(spawn_error(&r.label, &program, e), 127))?;
            let job = Job::new().map(Arc::new);
            if let Some(j) = &job {
                j.assign(child.as_raw_handle());
            }
            *state.job_object.lock().unwrap() = job;
            let status = child.wait().map_err(|e| StepError::Failed(e.to_string(), 1))?;
            *state.job_object.lock().unwrap() = None;
            return check_exit(&r.label, status.code());
        }

        // Background job: capture output into the log.
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        cmd.env("PYTHONIOENCODING", "utf-8").env("PYTHONUNBUFFERED", "1");
        cmd.creation_flags(CREATE_NO_WINDOW);
        let log_path = self.log_path(state, &plan.name);
        let mut log = std::fs::OpenOptions::new().create(true).append(true).open(&log_path).ok();
        if let Some(l) = log.as_mut() {
            // Secrets show as •••, never their values.
            let shown: Vec<String> = r.all_args().map(|a| invoke_core::text::quote_arg(&a.display())).collect();
            let _ = writeln!(l, "# {}\n# run {} {}\n# in {}\n", plan.input, program.display(), shown.join(" "), dir.display());
        }
        self.update(state, |i| i.log = Some(log_path.clone()));

        let mut child = cmd.spawn().map_err(|e| StepError::Failed(spawn_error(&r.label, &program, e), 127))?;
        let job = Job::new().map(Arc::new);
        if let Some(j) = &job {
            j.assign(child.as_raw_handle());
        }
        *state.job_object.lock().unwrap() = job;

        let (tx, rx) = std::sync::mpsc::channel::<String>();
        let readers: Vec<_> = [
            child.stdout.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
            child.stderr.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
        ]
        .into_iter()
        .flatten()
        .map(|reader| {
            let tx = tx.clone();
            std::thread::spawn(move || {
                output::read_lines(reader, |line| {
                    let _ = tx.send(line);
                })
            })
        })
        .collect();
        drop(tx);

        let mut last_emit = Instant::now();
        let mut parser = output::Parser::new(r.progress.clone(), r.count.clone());
        for line in rx {
            if let Some(l) = log.as_mut() {
                let _ = writeln!(l, "{line}");
            }
            let effect = parser.feed(&line);
            {
                let mut info = state.info.lock().unwrap();
                if !line.trim().is_empty() && !line.starts_with("::invoke ") {
                    info.tail.push(line.clone());
                    if info.tail.len() > 8 {
                        info.tail.remove(0);
                    }
                }
                if let Some(p) = parser.progress {
                    info.progress = Some(p);
                }
                info.count = parser.count;
                match effect {
                    output::Effect::Notice(n) => info.done.notice = Some(n),
                    output::Effect::Open(p) => info.done.action = Some(("Open".into(), p)),
                    output::Effect::Copy(t) => {
                        let _ = arboard::Clipboard::new().and_then(|mut c| c.set_text(t));
                    }
                    output::Effect::None => {}
                }
            }
            if last_emit.elapsed() > Duration::from_millis(250) {
                self.emit(state);
                last_emit = Instant::now();
            }
        }
        for h in readers {
            let _ = h.join();
        }
        let status = child.wait().map_err(|e| StepError::Failed(e.to_string(), 1))?;
        *state.job_object.lock().unwrap() = None;
        if let Some(l) = log.as_mut() {
            let _ = writeln!(l, "\n# exit code {}", status.code().map(|c| c.to_string()).unwrap_or_else(|| "?".into()));
        }
        if state.stop.load(Ordering::SeqCst) {
            return Err(StepError::Stopped);
        }
        check_exit(&r.label, status.code())
    }

    fn acquire(&self, tool: &str, limit: u32, state: &JobState) -> Result<SlotGuard<'_>, StepError> {
        let mut slots = self.slots.lock().unwrap();
        let mut queued = false;
        while *slots.get(tool).unwrap_or(&0) >= limit {
            if !queued {
                queued = true;
                drop(slots);
                self.update(state, |i| i.status = Status::Queued);
                slots = self.slots.lock().unwrap();
                continue;
            }
            if state.stop.load(Ordering::SeqCst) {
                return Err(StepError::Stopped);
            }
            slots = self.slot_freed.wait_timeout(slots, Duration::from_millis(500)).unwrap().0;
        }
        *slots.entry(tool.to_string()).or_default() += 1;
        Ok(SlotGuard { inner: self, tool: tool.to_string() })
    }

    fn log_path(&self, state: &JobState, name: &str) -> PathBuf {
        let dir = self.data_dir.join("logs");
        let _ = std::fs::create_dir_all(&dir);
        let (y, mo, d, h, mi, s) = invoke_win::local_time();
        let id = state.info.lock().unwrap().id;
        let safe: String = name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
        dir.join(format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}-{id}-{safe}.log"))
    }
}

struct SlotGuard<'a> {
    inner: &'a Inner,
    tool: String,
}

impl Drop for SlotGuard<'_> {
    fn drop(&mut self) {
        let mut slots = self.inner.slots.lock().unwrap();
        if let Some(n) = slots.get_mut(&self.tool) {
            *n = n.saturating_sub(1);
        }
        self.inner.slot_freed.notify_all();
    }
}

#[derive(Debug)]
enum StepError {
    Stopped,
    Failed(String, i32),
}

fn check_exit(label: &str, code: Option<i32>) -> Result<(), StepError> {
    match code {
        Some(0) => Ok(()),
        Some(c) => Err(StepError::Failed(format!("{label} exited with code {c}"), c)),
        None => Err(StepError::Failed(format!("{label} was ended"), 1)),
    }
}

fn spawn_error(label: &str, program: &Path, e: std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => format!("Couldn't start {label}: {} doesn't exist", program.display()),
        _ => format!("Couldn't start {label}: {e}"),
    }
}

/// `dir` if it exists, else the default folder, else the profile folder.
fn existing_dir(dir: Option<&Path>, default: &Path) -> PathBuf {
    if let Some(d) = dir.filter(|d| d.is_dir()) {
        return d.to_path_buf();
    }
    if default.is_dir() {
        return default.to_path_buf();
    }
    invoke_core::paths::user_profile().unwrap_or_else(|| PathBuf::from("."))
}

fn apply_env(cmd: &mut Command, env: &[(String, String)], remove: &[String], path_prepend: &[PathBuf]) {
    for k in remove {
        cmd.env_remove(k);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    if !path_prepend.is_empty() {
        let mut path = std::env::join_paths(path_prepend.iter()).unwrap_or_default();
        if let Some(old) = std::env::var_os("PATH") {
            path.push(";");
            path.push(old);
        }
        cmd.env("PATH", path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use invoke_core::plan::{Arg, Context};

    fn runner(dir: &Path) -> (Runner, Arc<Mutex<Vec<Event>>>) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let e2 = events.clone();
        let r = Runner::new(dir.to_path_buf(), |n| Err(format!("no secret {n}")), move |e| e2.lock().unwrap().push(e));
        (r, events)
    }

    fn plan_with(steps: Vec<Step>, dir: &Path) -> Plan {
        let home = invoke_core::Home::empty(dir);
        let mut p = Plan::shell(&home, &Context::default(), "test", "");
        p.name = "test".into();
        p.steps = steps;
        p
    }

    fn cmd_step(args: &[&str], mode: Mode) -> RunStep {
        RunStep {
            label: "cmd".into(),
            tool: Some("cmd".into()),
            program: which::which("cmd").map_err(|e| e.to_string()),
            base_args: vec![],
            args: args.iter().map(|a| Arg::text(*a)).collect(),
            cwd: None,
            env: vec![],
            path_prepend: vec![],
            mode,
            progress: regex::Regex::new(r"(?<pct>\d+)%").ok(),
            count: None,
            parallel: Some(1),
            params_json: None,
        }
    }

    fn wait(r: &Runner, id: u64) -> JobInfo {
        for _ in 0..200 {
            let j = r.jobs().into_iter().find(|j| j.id == id).unwrap();
            if j.status.finished() {
                return j;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("job {id} didn't finish");
    }

    #[test]
    fn job_exit_code_log_and_progress() {
        let dir = tempfile::tempdir().unwrap();
        let (r, _) = runner(dir.path());
        let id = r.start(plan_with(
            vec![Step::Run(cmd_step(&["/c", "echo 40% & echo ::invoke notice all good & exit 3"], Mode::Job))],
            dir.path(),
        ));
        let j = wait(&r, id);
        assert_eq!(j.status, Status::Failed("cmd exited with code 3".into()));
        assert_eq!(j.progress, Some(0.4));
        assert_eq!(j.done.notice.as_deref(), Some("all good"));
        let log = std::fs::read_to_string(j.log.unwrap()).unwrap();
        assert!(log.contains("40%") && log.contains("# exit code 3"), "{log}");
        assert_eq!(history::load(dir.path()).len(), 1);
    }

    #[test]
    fn files_then_program() {
        let dir = tempfile::tempdir().unwrap();
        let (r, _) = runner(dir.path());
        let target = dir.path().join("a").join("b");
        let id = r.start(plan_with(
            vec![
                Step::Mkdir(target.clone()),
                Step::Write { path: target.join("NOTES.md"), text: "hi".into(), append: false },
                Step::Run(RunStep { cwd: Some(target.clone()), ..cmd_step(&["/c", "type NOTES.md"], Mode::Job) }),
            ],
            dir.path(),
        ));
        let j = wait(&r, id);
        assert_eq!(j.status, Status::Done);
        assert_eq!(j.tail, vec!["hi".to_string()]);
    }

    #[test]
    fn stop_ends_the_process_tree() {
        let dir = tempfile::tempdir().unwrap();
        let (r, _) = runner(dir.path());
        let id = r.start(plan_with(vec![Step::Run(cmd_step(&["/c", "ping -n 30 127.0.0.1 > nul"], Mode::Job))], dir.path()));
        std::thread::sleep(Duration::from_millis(500));
        let t = Instant::now();
        r.stop(id);
        let j = wait(&r, id);
        assert_eq!(j.status, Status::Stopped);
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn secrets_must_resolve() {
        let dir = tempfile::tempdir().unwrap();
        let (r, _) = runner(dir.path());
        let mut step = cmd_step(&["/c", "echo"], Mode::Job);
        step.args.push(Arg(vec![invoke_core::plan::ArgPart::Secret("token".into())]));
        let id = r.start(plan_with(vec![Step::Run(step)], dir.path()));
        let j = wait(&r, id);
        assert_eq!(j.status, Status::Failed("no secret token".into()));
    }
}
