use std::{
    collections::{HashMap, VecDeque},
    io,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use tokio::{
    io::{AsyncBufReadExt, BufReader},
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::{Instant, sleep},
};
use uuid::Uuid;

use crate::{
    access::AccessError,
    config::Forward,
    kube::{Kubectl, clean},
};

const LOG_LIMIT: usize = 200;
const MAX_BACKOFF_SECS: u64 = 30;
const STABLE: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Stopped,
    Starting,
    Running,
    Retrying(u8),
    Failed,
    Stopping,
}

impl Status {
    pub fn active(self) -> bool {
        !matches!(self, Self::Stopped | Self::Failed)
    }
}

#[derive(Default)]
pub struct Session {
    pub status: Status,
    pub logs: VecDeque<String>,
    worker: Option<Worker>,
    restart: Option<Forward>,
}

struct Worker {
    port: u16,
    cancel: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

fn append_log(logs: &mut VecDeque<String>, message: &str) {
    if logs.len() >= LOG_LIMIT {
        logs.pop_front();
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    logs.push_back(format!(
        "{:02}:{:02}:{:02}  {}",
        secs / 3600 % 24,
        secs / 60 % 60,
        secs % 60,
        clean(message)
    ));
}

impl Session {
    fn log(&mut self, message: &str) {
        append_log(&mut self.logs, message);
    }

    fn stop(&mut self) {
        self.restart = None;
        if let Some(worker) = &mut self.worker {
            self.status = Status::Stopping;
            if let Some(cancel) = worker.cancel.take() {
                let _ = cancel.send(());
            }
        }
    }
}

enum Update {
    State(Status),
    Log(String),
    Access(AccessError),
    Finished(Option<String>),
}

type Sender = mpsc::Sender<(Uuid, Update)>;

pub struct Manager {
    kube: Kubectl,
    pub access_log: VecDeque<String>,
    sessions: HashMap<Uuid, Session>,
    tx: Sender,
    rx: mpsc::Receiver<(Uuid, Update)>,
}

impl Manager {
    pub fn new(kube: Kubectl) -> Self {
        let (tx, rx) = mpsc::channel(512);
        Self {
            kube,
            access_log: VecDeque::new(),
            sessions: HashMap::new(),
            tx,
            rx,
        }
    }

    pub fn record_access(&mut self, issue: &AccessError) {
        append_log(&mut self.access_log, &issue.to_string());
    }

    pub fn session(&self, id: Uuid) -> Option<&Session> {
        self.sessions.get(&id)
    }

    pub fn status(&self, id: Uuid) -> Status {
        self.session(id).map(|s| s.status).unwrap_or_default()
    }

    pub fn forget(&mut self, id: Uuid) {
        debug_assert!(!self.status(id).active());
        self.sessions.remove(&id);
    }

    pub fn start(&mut self, f: &Forward) {
        if self.status(f.id).active() {
            return;
        }
        let conflict = self
            .sessions
            .values()
            .any(|s| s.worker.as_ref().is_some_and(|w| w.port == f.local_port));
        let session = self.sessions.entry(f.id).or_default();
        if conflict {
            session.status = Status::Failed;
            session.log(&format!(
                "Port {} already in use by another forward",
                f.local_port
            ));
            return;
        }
        let (cancel, stop) = oneshot::channel();
        session.status = Status::Starting;
        session.log(&format!(
            "Starting {} / {} / {}/{}  {}:{}",
            f.context,
            f.namespace,
            f.kind.resource(),
            f.target,
            f.local_port,
            f.remote_port
        ));
        session.worker = Some(Worker {
            port: f.local_port,
            cancel: Some(cancel),
            task: tokio::spawn(supervise(
                self.kube.clone(),
                f.clone(),
                self.tx.clone(),
                stop,
            )),
        });
    }

    pub fn stop(&mut self, id: Uuid) {
        if let Some(session) = self.sessions.get_mut(&id) {
            session.stop();
        }
    }

    pub fn restart(&mut self, f: &Forward) {
        if self.status(f.id).active() {
            let session = self.sessions.get_mut(&f.id).unwrap();
            session.stop();
            session.restart = Some(f.clone());
        } else {
            self.start(f);
        }
    }

    // A worker owns its port through backoff and shutdown. Only its last event
    // releases the reservation, so a restart cannot race the old listener.
    pub async fn next(&mut self) {
        let (id, update) = self.rx.recv().await.expect("manager owns a sender");
        self.apply(id, update);
    }

    pub fn drain_ready(&mut self) {
        // Coalesce bursts of kubectl output without starving keyboard input.
        for _ in 0..64 {
            let Ok((id, update)) = self.rx.try_recv() else {
                break;
            };
            self.apply(id, update);
        }
    }

    fn apply(&mut self, id: Uuid, update: Update) {
        let session = self.sessions.get_mut(&id).expect("active session");
        match update {
            Update::Log(line) => session.log(&line),
            Update::Access(issue) => {
                session.log(&issue.to_string());
                self.record_access(&issue);
            }
            Update::State(status) => {
                if session.status != Status::Stopping {
                    session.status = status;
                }
            }
            Update::Finished(error) => {
                session.worker = None;
                if let Some(error) = error.filter(|_| session.status != Status::Stopping) {
                    session.status = Status::Failed;
                    if !session
                        .logs
                        .back()
                        .is_some_and(|line| line.ends_with(&error))
                    {
                        session.log(&error);
                    }
                } else {
                    session.status = Status::Stopped;
                    session.log("Stopped");
                }
                if let Some(f) = session.restart.take() {
                    self.start(&f);
                }
            }
        }
    }

    pub async fn shutdown(&mut self) {
        self.rx.close();
        for session in self.sessions.values_mut() {
            session.stop();
        }
        for session in self.sessions.values_mut() {
            if let Some(worker) = session.worker.take() {
                let _ = worker.task.await;
                session.status = Status::Stopped;
            }
        }
    }
}

#[derive(Debug, thiserror::Error)]
enum Failure {
    #[error("Cannot run kubectl: {0}")]
    Launch(io::Error),
    #[error("kubectl I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("{0}")]
    Exited(String),
    #[error("Timed out waiting for kubectl to listen")]
    Timeout,
}

struct Attempt {
    ready: Option<Instant>,
    permanent: bool,
}

struct Retries {
    connected: bool,
    count: u8,
    max: u8,
}

impl Retries {
    fn new(max: u8) -> Self {
        Self {
            connected: false,
            count: 0,
            max,
        }
    }

    fn next_delay(&mut self, attempt: &Attempt, error: &Failure) -> Option<u64> {
        if let Some(since) = attempt.ready {
            self.connected = true;
            if since.elapsed() >= STABLE {
                self.count = 0;
            }
        }
        if !self.connected || attempt.permanent || matches!(error, Failure::Launch(_)) {
            return None;
        }
        if self.count >= self.max {
            return None;
        }
        let delay = 2u64.saturating_pow(self.count.into()).min(MAX_BACKOFF_SECS);
        self.count += 1;
        Some(delay)
    }
}

async fn supervise(kube: Kubectl, f: Forward, tx: Sender, mut stop: oneshot::Receiver<()>) {
    let mut retries = Retries::new(f.max_retries);
    let error = loop {
        let mut attempt = Attempt {
            ready: None,
            permanent: false,
        };
        let Err(error) = attempt.run(&kube, &f, &tx, &mut stop).await else {
            break None;
        };
        let Some(delay) = retries.next_delay(&attempt, &error) else {
            break Some(error.to_string());
        };
        let message = format!(
            "{error} · retry {}/{} in {delay}s",
            retries.count, retries.max
        );
        let _ = tx.send((f.id, Update::Log(message))).await;
        let _ = tx
            .send((f.id, Update::State(Status::Retrying(retries.count))))
            .await;
        tokio::select! {
            biased;
            _ = &mut stop => break None,
            _ = sleep(Duration::from_secs(delay)) => {}
        }
        let _ = tx.send((f.id, Update::State(Status::Starting))).await;
    };
    let _ = tx.send((f.id, Update::Finished(error))).await;
}

impl Attempt {
    // Ok means user cancellation. All unexpected exits, including code 0,
    // mean the listener disappeared.
    async fn run(
        &mut self,
        kube: &Kubectl,
        f: &Forward,
        tx: &Sender,
        stop: &mut oneshot::Receiver<()>,
    ) -> Result<(), Failure> {
        let mut child = kube.forward(f).spawn().map_err(Failure::Launch)?;
        let mut out = BufReader::new(child.stdout.take().unwrap()).split(b'\n');
        let mut err = BufReader::new(child.stderr.take().unwrap()).split(b'\n');
        let (mut output_open, mut error_open) = (true, true);
        let mut last_error = None;
        let deadline = sleep(Duration::from_secs(75));
        tokio::pin!(deadline);
        let result = loop {
            let (chunk, stderr) = tokio::select! {
                _ = &mut *stop => break Ok(()),
                _ = &mut deadline, if self.ready.is_none() => break Err(Failure::Timeout),
                data = out.next_segment(), if output_open => (data, false),
                data = err.next_segment(), if error_open => (data, true),
                status = child.wait(), if !output_open && !error_open => {
                    let status = status?;
                    return Err(Failure::Exited(last_error.unwrap_or_else(|| format!("kubectl exited ({status})"))));
                }
            };
            let bytes = match chunk {
                Ok(Some(bytes)) => bytes,
                Ok(None) => {
                    if stderr {
                        error_open = false;
                    } else {
                        output_open = false;
                    }
                    continue;
                }
                Err(e) => break Err(e.into()),
            };
            let line = clean(&String::from_utf8_lossy(&bytes));
            if line.is_empty() {
                continue;
            }
            if !stderr
                && self.ready.is_none()
                && line.starts_with(&format!("Forwarding from 127.0.0.1:{} ->", f.local_port))
            {
                self.ready = Some(Instant::now());
                let _ = tx.send((f.id, Update::State(Status::Running))).await;
            }
            if stderr {
                if let Some(issue) = AccessError::forward(f, &line) {
                    self.permanent = true;
                    last_error = Some(issue.to_string());
                    let _ = tx.send((f.id, Update::Access(issue))).await;
                    continue;
                }
                let lower = line.to_lowercase();
                self.permanent |= ["address already in use", "unable to listen on port"]
                    .iter()
                    .any(|s| lower.contains(s));
                last_error = Some(line.clone());
            }
            let _ = tx.send((f.id, Update::Log(line))).await;
        };
        // kill() waits for process exit on both Unix and Windows.
        child.kill().await?;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn retry_budget_resets_only_after_stable_connection() {
        let mut retries = Retries::new(3);
        let mut attempt = Attempt {
            ready: None,
            permanent: false,
        };
        let error = Failure::Exited("disconnected".into());
        assert_eq!(retries.next_delay(&attempt, &error), None);
        attempt.ready = Some(Instant::now());
        assert_eq!(retries.next_delay(&attempt, &error), Some(1));
        attempt.ready = None;
        assert_eq!(retries.next_delay(&attempt, &error), Some(2));
        attempt.ready = Some(Instant::now());
        tokio::time::advance(Duration::from_secs(29)).await;
        assert_eq!(retries.next_delay(&attempt, &error), Some(4));
        assert_eq!(retries.next_delay(&attempt, &error), None);
        attempt.ready = Some(Instant::now());
        tokio::time::advance(STABLE).await;
        assert_eq!(retries.next_delay(&attempt, &error), Some(1));
        attempt.permanent = true;
        assert_eq!(retries.next_delay(&attempt, &error), None);
    }

    #[tokio::test(start_paused = true)]
    async fn retry_limits_and_capped_backoff() {
        let attempt = Attempt {
            ready: Some(Instant::now()),
            permanent: false,
        };
        let error = Failure::Exited("disconnected".into());
        assert_eq!(Retries::new(0).next_delay(&attempt, &error), None);
        let mut retries = Retries::new(u8::MAX);
        for delay in [1, 2, 4, 8, 16] {
            assert_eq!(retries.next_delay(&attempt, &error), Some(delay));
        }
        for _ in 5..u8::MAX {
            assert_eq!(retries.next_delay(&attempt, &error), Some(30));
        }
        assert_eq!(retries.next_delay(&attempt, &error), None);
    }

    #[test]
    fn bounded_logs() {
        let mut session = Session::default();
        for i in 0..300 {
            session.log(&i.to_string());
        }
        assert_eq!(session.logs.len(), LOG_LIMIT);
        assert!(session.logs[0].ends_with("100"));
    }
}
