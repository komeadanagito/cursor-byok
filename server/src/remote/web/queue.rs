//! Serializes desktop and phone messages with their checkpoint boundaries per conversation.
use super::*;
use crate::remote::agents::TurnOutcome;
use parking_lot::{Mutex, MutexGuard};
use std::collections::{HashMap, VecDeque};

const MAX_ITEMS: usize = 32;
const MAX_QUEUES: usize = 128;

#[derive(Default, Clone)]
pub(super) struct Queues(Arc<Mutex<HashMap<String, SharedQueue>>>);

pub(super) type SharedQueue = Arc<SessionQueue>;

pub(super) struct SessionQueue {
    state: Mutex<Queue>,
    changed: watch::Sender<u64>,
}

impl Default for SessionQueue {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            changed: watch::channel(0).0,
        }
    }
}

impl SessionQueue {
    pub(super) fn lock(&self) -> MutexGuard<'_, Queue> {
        self.state.lock()
    }

    fn try_lock(&self) -> Option<MutexGuard<'_, Queue>> {
        self.state.try_lock()
    }

    fn bump(&self) {
        self.changed
            .send_modify(|version| *version = version.wrapping_add(1));
    }

    fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }
}

struct CursorTurn {
    id: String,
    /// Adopted speculatively from `WatchSessions` Overview rather than observed on the live stream.
    from_overview: bool,
}

#[derive(Default)]
pub(super) struct Queue {
    // T3 QueuedRunOrder.ts: only the user-message lane is reorderable.
    items: VecDeque<Message>,
    paused: bool,
    resume_after_stop: bool,
    watching: bool,
    /// True while a turn is being prepared/dispatched outside the queue lock.
    dispatching: bool,
    /// True while a Cursor post-turn checkpoint capture is running outside the queue lock.
    capturing_after: bool,
    cursor_turn: Option<CursorTurn>,
    reverting: bool,
    cursor_history: Option<checkpoint::CursorHistory>,
    settled: VecDeque<String>,
    listeners: usize,
    checkpoint: Option<(String, TurnCheckpoint)>,
    revision: u64,
}

pub(super) struct Message {
    id: String,
    text: String,
    settings: Settings,
    grant: Grant,
}

pub(super) enum Settings {
    Cursor(
        pb::AgentMode,
        Box<pb::RequestedModel>,
        Vec<Arc<crate::remote::images::Image>>,
    ),
    Agent {
        images: Vec<Arc<crate::remote::images::Image>>,
        model: Option<String>,
        mode: Option<String>,
        effort: Option<String>,
    },
}

impl Message {
    fn image_count(&self) -> usize {
        match &self.settings {
            Settings::Agent { images, .. } | Settings::Cursor(_, _, images) => images.len(),
        }
    }

    pub(super) fn new(text: String, settings: Settings, grant: Grant) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            text,
            settings,
            grant,
        }
    }
}

enum FlagKind {
    Dispatching,
    CapturingAfter,
}

/// Ensures an in-flight flag is always cleared even if an async dispatch/capture future is dropped.
struct FlagGuard {
    queue: SharedQueue,
    kind: FlagKind,
    armed: bool,
}

impl FlagGuard {
    fn dispatching(queue: SharedQueue) -> Self {
        Self {
            queue,
            kind: FlagKind::Dispatching,
            armed: true,
        }
    }

    fn capturing_after(queue: SharedQueue) -> Self {
        Self {
            queue,
            kind: FlagKind::CapturingAfter,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for FlagGuard {
    fn drop(&mut self) {
        if self.armed {
            let mut q = self.queue.lock();
            match self.kind {
                FlagKind::Dispatching => q.dispatching = false,
                FlagKind::CapturingAfter => q.capturing_after = false,
            }
            drop(q);
            self.queue.bump();
        }
    }
}

struct SettledWork {
    checkpoint: Option<(String, TurnCheckpoint)>,
    workspace: Option<String>,
}

impl Queues {
    pub(super) fn discard_expired(&self) {
        // A queue lock is never held across I/O; try_lock handles any transient
        // contention without blocking network shutdown. Delivery also checks the generation.
        for queue in self.0.lock().values() {
            if let Some(mut active) = queue.try_lock() {
                active.discard_expired();
            } else {
                let queue = queue.clone();
                tokio::task::spawn_blocking(move || queue.lock().discard_expired());
            }
        }
    }

    pub(super) fn get(&self, id: &str) -> Result<SharedQueue, Refusal> {
        let mut all = self.0.lock();
        if all.len() >= MAX_QUEUES && !all.contains_key(id) {
            all.retain(|_, q| {
                Arc::strong_count(q) > 1
                    || q.try_lock().is_none_or(|q| {
                        q.cursor_turn.is_some()
                            || q.checkpoint.is_some()
                            || q.dispatching
                            || q.capturing_after
                            || !q.items.is_empty()
                    })
            });
            if all.len() >= MAX_QUEUES {
                return Err(Refusal::QueueFull);
            }
        }
        Ok(all.entry(id.to_owned()).or_default().clone())
    }

    /// Returns whether the visible queue changed, even if the agent stayed idle.
    pub(super) fn project(
        &self,
        id: Option<&str>,
        status: &mut Value,
        overview: &Overview,
    ) -> bool {
        let queue = id.and_then(|id| self.0.lock().get(id).cloned());
        let Some(queue) = queue else {
            return Queue::default().project_items(status);
        };
        let mut q = queue.lock();
        q.discard_expired();
        if let Some(session_id) = id {
            q.reconcile_cursor_turn(overview, session_id);
        }
        if q.cursor_turn.is_some() {
            status["running"] = true.into();
        }
        if q.revision > 0 {
            status["checkpointRev"] =
                json!(status["checkpointRev"].as_u64().unwrap_or_default() + q.revision);
        }
        q.project_items(status)
    }
}

impl Queue {
    fn project_items(&self, status: &mut Value) -> bool {
        let paused = self
            .items
            .front()
            .is_some_and(|item| self.paused || item.grant.is_cancelled());
        if status["queuePaused"] == paused
            && status["queued"].as_array().is_some_and(|previous| {
                previous.len() == self.items.len()
                    && previous.iter().zip(&self.items).all(|(row, item)| {
                        row["id"] == item.id
                            && row["text"] == item.text
                            && row["images"] == item.image_count()
                    })
            })
        {
            return false;
        }
        status["queued"] = Value::Array(
            self.items
                .iter()
                .map(|item| json!({"id":item.id,"text":item.text,"images":item.image_count()}))
                .collect(),
        );
        status["queuePaused"] = paused.into();
        true
    }

    fn discard_expired(&mut self) {
        self.items
            .retain(|item| !item.grant.generation.is_cancelled());
        if self.items.is_empty() {
            self.paused = false;
            self.resume_after_stop = false;
        }
    }

    fn check_text(
        &self,
        text: &str,
        except: Option<&str>,
        image_count: usize,
    ) -> Result<(), Refusal> {
        if text.trim().is_empty() && image_count == 0 {
            return Err(Refusal::Gone);
        }
        let total = self
            .items
            .iter()
            .filter(|m| Some(m.id.as_str()) != except)
            .map(|m| m.text.len())
            .sum::<usize>();
        if total + text.len() > MAX_MESSAGE_BYTES {
            return Err(Refusal::QueueFull);
        }
        Ok(())
    }

    pub(super) fn pause(&mut self) {
        self.resume_after_stop = false;
        self.paused = !self.items.is_empty();
    }

    pub(super) fn running(&self) -> Option<&str> {
        self.cursor_turn.as_ref().map(|turn| turn.id.as_str())
    }

    pub(super) fn change(&mut self, command: Command, grant: &Grant) -> Result<(), Refusal> {
        self.discard_expired();
        if grant.is_cancelled() {
            return Err(Refusal::Gone);
        }
        let index = |id: &str| {
            self.items
                .iter()
                .position(|m| m.id == id)
                .ok_or(Refusal::Gone)
        };
        match command {
            Command::QueueEdit { id, text } => {
                let i = index(&id)?;
                self.check_text(&text, Some(&id), self.items[i].image_count())?;
                if self.items[i].grant.generation.is_cancelled() {
                    return Err(Refusal::Gone);
                }
                self.items[i].text = text;
                self.items[i].grant = grant.clone();
            }
            Command::QueueMove { id, before_id } => {
                let i = index(&id)?;
                let target = before_id
                    .as_deref()
                    .map(index)
                    .transpose()?
                    .unwrap_or(self.items.len());
                let item = self.items.remove(i).ok_or(Refusal::Gone)?;
                self.items.insert(target - usize::from(i < target), item);
            }
            Command::QueueRemove { id } => {
                let i = index(&id)?;
                self.items.remove(i);
                if self.items.is_empty() {
                    self.pause();
                }
            }
            Command::QueueResume if !self.items.is_empty() => {
                // Only an explicit resume from a currently authorized device can
                // take responsibility for work left by a revoked device.
                for item in &mut self.items {
                    if item.grant.session.is_cancelled() && !item.grant.generation.is_cancelled() {
                        item.grant = grant.clone();
                    }
                }
                // A stop can be acknowledged before the driver reports cancellation
                // or before the final checkpoint has finished writing.
                self.resume_after_stop |= self.paused;
                self.paused = false;
            }
            _ => return Err(Refusal::Gone),
        }
        Ok(())
    }

    fn adopt_cursor_turn(&mut self, overview: &Overview, id: &str) {
        self.reconcile_cursor_turn(overview, id);
        if self.cursor_turn.is_none() {
            self.cursor_turn = overview
                .cursor_turns(id)
                .find(|turn| !self.settled.iter().any(|old| old == turn))
                .map(|turn| CursorTurn {
                    id: turn.to_owned(),
                    from_overview: true,
                });
        }
    }

    /// Drops a speculatively adopted Overview turn once Overview itself reports it is gone.
    fn reconcile_cursor_turn(&mut self, overview: &Overview, id: &str) {
        if let Some(turn) = &self.cursor_turn {
            if turn.from_overview && !overview.cursor_turns(id).any(|live| live == turn.id) {
                self.cursor_turn = None;
            }
        }
    }

    fn record_settled(&mut self, turn_id: String) {
        if turn_id.is_empty() {
            return;
        }
        self.settled.push_back(turn_id);
        if self.settled.len() > MAX_ITEMS {
            self.settled.pop_front();
        }
    }

    fn on_cursor_event(
        &mut self,
        overview: &Overview,
        id: &str,
        event: &Event,
    ) -> Option<SettledWork> {
        match event {
            Event::ConversationState(state) => {
                self.cursor_history = Some(checkpoint::CursorHistory::of(state));
                self.reconcile_cursor_turn(overview, id);
                None
            }
            Event::TurnStarted(turn) if !self.settled.contains(&turn.turn_id) => {
                if !turn.turn_id.is_empty() {
                    self.cursor_turn = Some(CursorTurn {
                        id: turn.turn_id.clone(),
                        from_overview: false,
                    });
                }
                None
            }
            Event::TurnAwaitingInput(asked) if !self.settled.contains(&asked.turn_id) => {
                if !asked.turn_id.is_empty() {
                    self.cursor_turn = Some(CursorTurn {
                        id: asked.turn_id.clone(),
                        from_overview: false,
                    });
                }
                None
            }
            Event::TurnSettled(turn) => {
                let id_str = turn.turn_id.as_str();
                if !id_str.is_empty() && self.settled.iter().any(|old| old == id_str) {
                    if self.running() == Some(id_str) {
                        self.cursor_turn = None;
                    }
                    return None;
                }
                let had_active = self.cursor_turn.is_some() || self.checkpoint.is_some();
                if id_str.is_empty() && !had_active {
                    return None;
                }
                self.cursor_turn = None;
                // Multiple viewers can replay the same settlement; the overview may lag it.
                self.record_settled(turn.turn_id.clone());
                self.adopt_cursor_turn(overview, id);
                let checkpoint = self.checkpoint.take();
                if checkpoint.is_some() {
                    self.capturing_after = true;
                }
                if turn.outcome() != pb::AgentHostTurnOutcome::Completed && !self.resume_after_stop
                {
                    self.pause();
                }
                let workspace = overview.workspace_of(id);
                Some(SettledWork {
                    checkpoint,
                    workspace,
                })
            }
            _ => None,
        }
    }
}

async fn deliver_io(
    queue: &SharedQueue,
    runtime: &Workspace,
    id: &str,
    message: &Message,
    workspace: Option<String>,
    mut guard: FlagGuard,
) -> Result<(), Refusal> {
    if message.grant.is_cancelled() {
        return Err(Refusal::Gone);
    }
    let baseline = if let Some(path) = workspace {
        checkpoint::capture_before(std::path::Path::new(&path), id, &message.text)
            .await
            .ok()
            .flatten()
            .map(|before| (path, before))
    } else {
        None
    };
    if message.grant.is_cancelled() {
        return Err(Refusal::Gone);
    }
    match &message.settings {
        Settings::Cursor(mode, model, images) => {
            let before = queue.lock().cursor_history;
            let turn = runtime
                .sessions
                .send(id, message.text.clone(), *mode, (**model).clone(), images)
                .await?;
            let mut baseline = baseline;
            if let Some((_, cp)) = &mut baseline {
                cp.cursor = Some(checkpoint::CursorBoundary {
                    turn_id: turn.clone(),
                    before,
                    after: None,
                });
            }
            let late_settled = {
                let mut q = queue.lock();
                if baseline.is_some() {
                    q.revision += 1;
                }
                let already_settled = !turn.is_empty() && q.settled.iter().any(|s| s == &turn);
                let late = if already_settled {
                    if baseline.is_some() {
                        q.capturing_after = true;
                    }
                    Some(SettledWork {
                        checkpoint: baseline,
                        workspace: runtime.overview.borrow().workspace_of(id),
                    })
                } else {
                    if !turn.is_empty() {
                        q.cursor_turn = Some(CursorTurn {
                            id: turn,
                            from_overview: false,
                        });
                    }
                    q.checkpoint = baseline;
                    None
                };
                q.dispatching = false;
                guard.disarm();
                late
            };
            queue.bump();
            if let Some(work) = late_settled {
                spawn_settled_work(queue.clone(), runtime.clone(), id.to_owned(), work);
            }
        }
        Settings::Agent {
            images,
            model,
            mode,
            effort,
        } => {
            let shared = runtime.agents.get_session(id).ok_or(Refusal::Gone)?;
            if let Some(model) = model {
                let agent = shared.lock().agent;
                if runtime
                    .models
                    .agent_models(agent)
                    .await?
                    .is_some_and(|models| !models.iter().any(|m| m.id == *model))
                {
                    return Err(Refusal::NoModel);
                }
            }
            if message.grant.is_cancelled() {
                return Err(Refusal::Gone);
            }
            runtime
                .agents
                .send(
                    id,
                    Prompt {
                        text: &message.text,
                        images,
                        grant: &message.grant.session,
                    },
                    model.as_deref(),
                    mode.as_deref(),
                    effort.as_deref(),
                )
                .await?;
            if let Some((_, before)) = baseline {
                shared.lock().record_first_checkpoint(before);
            }
            let start_watch = {
                let mut q = queue.lock();
                q.dispatching = false;
                guard.disarm();
                !q.watching && !q.items.is_empty() && !q.paused
            };
            queue.bump();
            if start_watch {
                watch_agent(queue, runtime, id, &shared);
            }
        }
    }
    Ok(())
}

fn spawn_settled_work(queue: SharedQueue, runtime: Workspace, id: String, work: SettledWork) {
    tokio::spawn(async move {
        if let Some((path, mut before)) = work.checkpoint {
            if let Some(boundary) = before.cursor.as_mut() {
                boundary.after = queue.lock().cursor_history;
            }
            let mut guard = FlagGuard::capturing_after(queue.clone());
            let captured = checkpoint::capture_after(std::path::Path::new(&path), &id, before)
                .await
                .is_ok();
            {
                let mut q = queue.lock();
                if captured {
                    q.revision += 1;
                }
                q.capturing_after = false;
                guard.disarm();
            }
            queue.bump();
        }
        let _ = Box::pin(advance(&queue, &runtime, &id, work.workspace)).await;
    });
}

async fn advance(
    queue: &SharedQueue,
    runtime: &Workspace,
    id: &str,
    workspace: Option<String>,
) -> Result<(), Refusal> {
    loop {
        let item = {
            let mut q = queue.lock();
            q.discard_expired();
            if q.paused || q.dispatching || q.capturing_after || q.cursor_turn.is_some() {
                return Ok(());
            }
            q.resume_after_stop = false;
            let Some(item) = q.items.pop_front() else {
                return Ok(());
            };
            q.dispatching = true;
            item
        };
        let guard = FlagGuard::dispatching(queue.clone());
        match deliver_io(queue, runtime, id, &item, workspace.clone(), guard).await {
            Ok(()) => return Ok(()),
            // The network can close during a checkpoint or CLI setup. In
            // either case only still-authorized work may own the next turn.
            Err(_) if item.grant.generation.is_cancelled() => continue,
            Err(err) => {
                {
                    let mut q = queue.lock();
                    q.items.push_front(item);
                    q.paused = true;
                }
                queue.bump();
                return Err(err);
            }
        }
    }
}

pub(super) struct RevertGuard(SharedQueue);

impl Drop for RevertGuard {
    fn drop(&mut self) {
        self.0.lock().reverting = false;
        self.0.bump();
    }
}

impl RevertGuard {
    pub(super) fn acquire(queue: SharedQueue) -> Result<Self, Refusal> {
        let mut q = queue.lock();
        if q.reverting
            || q.dispatching
            || q.capturing_after
            || q.cursor_turn.is_some()
            || q.checkpoint.is_some()
            || !q.items.is_empty()
        {
            return Err(Refusal::CheckpointBusy);
        }
        q.reverting = true;
        drop(q);
        Ok(Self(queue))
    }

    pub(super) fn history(&self) -> Option<checkpoint::CursorHistory> {
        self.0.lock().cursor_history
    }
}

pub(super) async fn submit(
    queue: &SharedQueue,
    runtime: &Workspace,
    id: &str,
    message: Message,
    workspace: Option<String>,
    shared: Option<&SharedSession>,
) -> Result<bool, Refusal> {
    let overview = shared.is_none().then(|| runtime.overview.borrow().clone());
    let immediate = {
        let mut q = queue.lock();
        q.discard_expired();
        if message.grant.is_cancelled() {
            return Err(Refusal::Gone);
        }
        if q.reverting || shared.is_some_and(|state| state.lock().rewound()) {
            return Err(Refusal::CheckpointBusy);
        }
        q.check_text(&message.text, None, message.image_count())?;
        if let Some(overview) = &overview {
            q.adopt_cursor_turn(overview, id);
        }
        let busy = shared.is_some_and(|session| session.lock().busy());
        if !busy
            && !q.dispatching
            && !q.capturing_after
            && q.cursor_turn.is_none()
            && q.items.is_empty()
        {
            q.dispatching = true;
            Some(message)
        } else {
            if q.items.len() >= MAX_ITEMS {
                return Err(Refusal::QueueFull);
            }
            q.items.push_back(message);
            None
        }
    };
    if let Some(message) = immediate {
        let guard = FlagGuard::dispatching(queue.clone());
        deliver_io(queue, runtime, id, &message, workspace, guard).await?;
        return Ok(false);
    }
    if let Some(shared) = shared {
        watch_agent(queue, runtime, id, shared);
    }
    queue.bump();
    Ok(true)
}

pub(super) async fn resume(
    queue: &SharedQueue,
    runtime: &Workspace,
    id: &str,
    shared: Option<&SharedSession>,
    workspace: Option<String>,
) -> Result<(), Refusal> {
    if let Some(shared) = shared {
        if !shared.lock().busy() {
            advance(queue, runtime, id, workspace).await?;
        }
        watch_agent(queue, runtime, id, shared);
    } else {
        advance(queue, runtime, id, workspace).await?;
    }
    Ok(())
}

fn watch_agent(queue: &SharedQueue, runtime: &Workspace, id: &str, shared: &SharedSession) {
    {
        let mut q = queue.lock();
        if q.watching || q.items.is_empty() || q.paused {
            return;
        }
        q.watching = true;
    }
    let queue = queue.clone();
    let runtime = runtime.clone();
    let id = id.to_owned();
    let shared = shared.clone();
    let mut changes = shared.lock().notify.subscribe();
    let mut queue_changes = queue.subscribe();
    tokio::spawn(async move {
        enum Next {
            Stop,
            Wait(Grant),
            Dispatch(String),
        }
        loop {
            changes.borrow_and_update();
            queue_changes.borrow_and_update();
            let next = {
                let mut q = queue.lock();
                q.discard_expired();
                if q.items.is_empty() || q.paused {
                    q.watching = false;
                    Next::Stop
                } else if q.dispatching {
                    Next::Wait(q.items[0].grant.clone())
                } else {
                    let (busy, success, workspace) = {
                        let state = shared.lock();
                        (
                            state.busy(),
                            state.last_outcome == Some(TurnOutcome::Completed),
                            state.workspace.clone(),
                        )
                    };
                    if busy {
                        Next::Wait(q.items[0].grant.clone())
                    } else if !success && !q.resume_after_stop {
                        q.pause();
                        q.watching = false;
                        Next::Stop
                    } else {
                        Next::Dispatch(workspace)
                    }
                }
            };
            match next {
                Next::Stop => break,
                Next::Dispatch(workspace) => {
                    if advance(&queue, &runtime, &id, Some(workspace))
                        .await
                        .is_err()
                    {
                        let mut q = queue.lock();
                        q.pause();
                        q.watching = false;
                        break;
                    }
                }
                Next::Wait(grant) => {
                    tokio::select! {
                        () = runtime.stop.cancelled() => {
                            queue.lock().watching = false;
                            break;
                        }
                        _ = changes.changed() => {}
                        _ = queue_changes.changed() => {}
                        () = grant.session.cancelled() => {
                            let mut q = queue.lock();
                            q.discard_expired();
                            if q.items.front().is_some_and(|m| m.grant.is_cancelled()) {
                                q.pause();
                                q.watching = false;
                                break;
                            }
                        }
                    }
                }
            }
        }
    });
}

impl Workspace {
    // Keep the existing Cursor attachment until its last scheduled turn settles,
    // even if the originating browser changes tabs or closes its connection.
    pub(super) async fn cursor_events(&self, id: &str) -> Result<Events, Refusal> {
        let mut stream = Box::pin(self.sessions.attach(id)?);
        let queue = self.queues.get(id)?;
        {
            let overview = self.overview.borrow();
            let mut q = queue.lock();
            q.listeners += 1;
            q.adopt_cursor_turn(&overview, id);
        }
        let (tx, rx) = tokio::sync::mpsc::channel(32);
        let runtime = self.clone();
        let id = id.to_owned();
        tokio::spawn(async move {
            let mut detached = false;
            let mut queue_changes = queue.subscribe();
            loop {
                if detached {
                    queue_changes.borrow_and_update();
                    let mut q = queue.lock();
                    q.discard_expired();
                    if q.listeners > 1 {
                        // Simultaneously detached viewers must leave one listener to
                        // settle work still owned by another authorized session.
                        q.listeners -= 1;
                        return;
                    }
                    if q.checkpoint.is_none()
                        && !q.capturing_after
                        && !q.dispatching
                        && (q.items.is_empty() || q.paused)
                    {
                        break;
                    }
                }
                let item = tokio::select! {
                    () = runtime.stop.cancelled() => break,
                    () = tx.closed(), if !detached => { detached = true; continue; }
                    Ok(()) = queue_changes.changed(), if detached => continue,
                    item = stream.next() => item,
                };
                let Some(item) = item else { break };
                let settled_work = if let Ok(envelope) = &item {
                    if let Some(
                        event @ (Event::TurnStarted(_)
                        | Event::TurnAwaitingInput(_)
                        | Event::TurnSettled(_)
                        | Event::ConversationState(_)),
                    ) = &envelope.event
                    {
                        let overview = runtime.overview.borrow();
                        let work = queue.lock().on_cursor_event(&overview, &id, event);
                        if work.is_some() {
                            queue.bump();
                        }
                        work
                    } else {
                        None
                    }
                } else {
                    None
                };
                let failed = item.is_err();
                // Send TurnSettled to the viewer immediately so UI transitions to idle
                // without waiting for git snapshots or the next queued SendMessage RPC.
                if !detached && tx.send(item).await.is_err() {
                    detached = true;
                }
                if let Some(work) = settled_work {
                    spawn_settled_work(queue.clone(), runtime.clone(), id.clone(), work);
                }
                if failed {
                    break;
                }
            }
            {
                let mut q = queue.lock();
                q.listeners -= 1;
                if q.listeners == 0 && q.cursor_turn.take().is_some() {
                    // A lost stream is not proof of successful completion.
                    q.pause();
                }
            }
            queue.bump();
        });
        Ok(Box::pin(futures_util::stream::unfold(
            rx,
            |mut rx| async move { rx.recv().await.map(|event| (event, rx)) },
        )))
    }
}
