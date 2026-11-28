use crate::{
    commands::{Call, Project},
    worker::{Job, Output, Preview, Process},
};
use eframe::egui;
use std::{
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

pub struct LiveEdit {
    pub visible: bool,
    pub commit: bool,
    apply_requested: bool,
    requested: Vec<Call>,
    generation: u64,
    due: Instant,
    task: Option<(u64, Receiver<Result<Option<Preview>, String>>)>,
    result: Option<(u64, Option<Preview>)>,
    pub error: Option<String>,
}

impl Default for LiveEdit {
    fn default() -> Self {
        Self {
            visible: true,
            commit: false,
            apply_requested: false,
            requested: Vec::new(),
            generation: 0,
            due: Instant::now(),
            task: None,
            result: None,
            error: None,
        }
    }
}

impl LiveEdit {
    pub fn invalidate(&mut self) {
        self.generation += 1;
        self.requested.clear();
        self.result = None;
        self.error = None;
        self.commit = false;
        self.apply_requested = false;
    }

    pub fn request_apply(&mut self) {
        self.apply_requested = true;
    }

    pub fn project(&self) -> Option<&Project> {
        self.visible
            .then_some(self.result.as_ref())
            .flatten()
            .filter(|(generation, _)| *generation == self.generation)
            .and_then(|(_, result)| result.as_ref())
            .map(|preview| &preview.project)
    }

    pub fn ready(&self) -> bool {
        self.project().is_some()
    }

    pub fn missed(&self) -> bool {
        self.result
            .as_ref()
            .is_some_and(|(generation, result)| *generation == self.generation && result.is_none())
    }

    pub fn calculating(&self) -> bool {
        (self.visible || self.commit)
            && self.error.is_none()
            && !self.requested.is_empty()
            && !self
                .result
                .as_ref()
                .is_some_and(|(generation, _)| *generation == self.generation)
    }

    pub fn update(
        &mut self,
        ctx: &egui::Context,
        project: &Project,
        calls: Vec<Call>,
    ) -> Option<Preview> {
        if calls != self.requested {
            self.generation += 1;
            self.due = Instant::now() + Duration::from_millis(160);
            self.requested = calls;
            self.error = None;
            self.commit = false;
            if self.requested.is_empty() {
                self.result = None;
            }
        }
        if std::mem::take(&mut self.apply_requested) {
            self.commit = !self.requested.is_empty();
        }
        if let Some((generation, task)) = &self.task {
            let message = match task.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => Some(Err("Рабочий процесс остановлен".into())),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(message) = message {
                if *generation == self.generation {
                    match message {
                        Ok(result) => self.result = Some((*generation, result)),
                        Err(err) => {
                            self.error = Some(err);
                            self.result = None;
                            self.commit = false;
                        }
                    }
                }
                self.task = None;
            }
        }
        if self.commit
            && self
                .result
                .as_ref()
                .is_some_and(|(generation, _)| *generation == self.generation)
        {
            let (_, result) = self.result.take()?;
            self.invalidate();
            return result;
        }
        if self.calculating() && self.task.is_none() && (self.commit || Instant::now() >= self.due)
        {
            let job = Job::LivePreview {
                project: project.clone(),
                calls: self.requested.clone(),
            };
            let (send, receive) = mpsc::channel();
            let repaint = ctx.clone();
            std::thread::spawn(move || {
                let _ = send.send(calculate(job));
                repaint.request_repaint();
            });
            self.task = Some((self.generation, receive));
        }
        if self.calculating() || self.task.is_some() {
            ctx.request_repaint_after(Duration::from_millis(40));
        }
        None
    }
}

fn calculate(job: Job) -> Result<Option<Preview>, String> {
    let mut process = Process::start(job).map_err(|err| format!("{err:#}"))?;
    loop {
        match process.poll().map_err(|err| format!("{err:#}"))? {
            Some(Ok(Output::LivePreview(preview))) => return Ok(preview),
            Some(Ok(_)) => return Err("Рабочий процесс вернул неожиданный ответ".into()),
            Some(Err(err)) => return Err(err),
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}
