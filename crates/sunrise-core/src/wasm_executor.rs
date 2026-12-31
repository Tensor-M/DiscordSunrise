//! Bounded worker pool for offloading blocking WASM plugin jobs from `UiWorker`.
//!
//! Each WASM plugin gets its own FIFO queue so jobs targeting the same plugin run
//! sequentially (e.g., `on_setting_change` completes before a following `on_ui_event`),
//! while jobs targeting different WASM plugins can execute concurrently up to a fixed
//! OS thread cap.

use parking_lot::{Condvar, Mutex};
use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

pub const DEFAULT_WASM_WORKERS: usize = 4;
pub const DEFAULT_MAX_QUEUED_PER_PLUGIN: usize = 64;

#[derive(Debug)]
pub enum WasmEnqueueError {
    Closed,
    QueueFull { plugin_id: String, limit: usize },
    SpawnFailed(std::io::Error),
}

impl std::fmt::Display for WasmEnqueueError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Closed => write!(f, "WASM executor is closed"),
            Self::QueueFull { plugin_id, limit } => {
                write!(
                    f,
                    "WASM queue for plugin '{plugin_id}' is full (limit {limit})"
                )
            }
            Self::SpawnFailed(err) => write!(f, "could not spawn WASM worker thread: {err}"),
        }
    }
}

struct WasmTask {
    job_name: &'static str,
    work: Box<dyn FnOnce() + Send + 'static>,
}

type Spawner = Arc<dyn Fn(String, Box<dyn FnOnce() + Send + 'static>) -> std::io::Result<()> + Send + Sync>;

struct ExecutorState {
    queues: HashMap<String, VecDeque<WasmTask>>,
    running: HashSet<String>,
    ready: VecDeque<String>,
    spawned_workers: usize,
    next_worker_id: usize,
    idle_workers: usize,
    is_closed: bool,
}

impl ExecutorState {
    fn new() -> Self {
        Self {
            queues: HashMap::new(),
            running: HashSet::new(),
            ready: VecDeque::new(),
            spawned_workers: 0,
            next_worker_id: 0,
            idle_workers: 0,
            is_closed: false,
        }
    }
}

struct Inner {
    state: Mutex<ExecutorState>,
    changed: Condvar,
    max_workers: usize,
    max_queued_per_plugin: usize,
    spawner: Spawner,
}

pub(crate) struct WasmExecutor {
    inner: Arc<Inner>,
}

impl WasmExecutor {
    pub fn new() -> Self {
        Self::with_limits(DEFAULT_WASM_WORKERS, DEFAULT_MAX_QUEUED_PER_PLUGIN)
    }

    pub fn with_limits(max_workers: usize, max_queued_per_plugin: usize) -> Self {
        Self::with_spawner(max_workers, max_queued_per_plugin, default_spawner())
    }

    pub fn with_spawner(
        max_workers: usize,
        max_queued_per_plugin: usize,
        spawner: Spawner,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(ExecutorState::new()),
                changed: Condvar::new(),
                max_workers: max_workers.max(1),
                max_queued_per_plugin: max_queued_per_plugin.max(1),
                spawner,
            }),
        }
    }

    pub fn submit<F>(
        &self,
        plugin_id: String,
        job_name: &'static str,
        work: F,
    ) -> Result<(), WasmEnqueueError>
    where
        F: FnOnce() + Send + 'static,
    {
        let mut state = self.inner.state.lock();
        if state.is_closed {
            return Err(WasmEnqueueError::Closed);
        }
        let current_len = state.queues.get(&plugin_id).map_or(0, VecDeque::len);
        if current_len >= self.inner.max_queued_per_plugin {
            return Err(WasmEnqueueError::QueueFull {
                plugin_id,
                limit: self.inner.max_queued_per_plugin,
            });
        }

        let was_empty = current_len == 0;
        let pushed_ready = was_empty && !state.running.contains(&plugin_id);
        state
            .queues
            .entry(plugin_id.clone())
            .or_default()
            .push_back(WasmTask {
                job_name,
                work: Box::new(work),
            });
        if pushed_ready {
            state.ready.push_back(plugin_id.clone());
        }

        let should_spawn = !state.ready.is_empty()
            && state.idle_workers == 0
            && state.spawned_workers < self.inner.max_workers;
        if should_spawn {
            let worker_id = state.next_worker_id;
            state.next_worker_id += 1;
            state.spawned_workers += 1;
            drop(state);

            let inner = Arc::clone(&self.inner);
            let thread_name = format!("sunrise-wasm-worker-{worker_id}");
            let spawn_result = (self.inner.spawner)(
                thread_name,
                Box::new(move || worker_loop(inner)),
            );
            if let Err(err) = spawn_result {
                let mut state = self.inner.state.lock();
                state.spawned_workers = state.spawned_workers.saturating_sub(1);
                if state.spawned_workers == 0 {
                    // No worker exists to drain the task we just enqueued; roll it back cleanly.
                    if let Some(queue) = state.queues.get_mut(&plugin_id) {
                        let _ = queue.pop_back();
                        if queue.is_empty() {
                            state.queues.remove(&plugin_id);
                            if pushed_ready {
                                state.ready.retain(|id| id != &plugin_id);
                            }
                        }
                    }
                    return Err(WasmEnqueueError::SpawnFailed(err));
                }
                tracing::warn!(
                    plugin = %plugin_id,
                    job = job_name,
                    error = %err,
                    "could not spawn additional WASM worker thread; existing workers will drain queue"
                );
                self.inner.changed.notify_one();
            }
        } else {
            self.inner.changed.notify_one();
        }
        Ok(())
    }

    pub fn close(&self) {
        let dropped_tasks = {
            let mut state = self.inner.state.lock();
            state.is_closed = true;
            state.ready.clear();
            let drained: Vec<WasmTask> = state
                .queues
                .drain()
                .flat_map(|(_, q)| q.into_iter())
                .collect();
            self.inner.changed.notify_all();
            drained
        };
        // Drop queued closures outside the lock so any RAII guards run safely.
        drop(dropped_tasks);
    }
}

impl Drop for WasmExecutor {
    fn drop(&mut self) {
        self.close();
    }
}

fn default_spawner() -> Spawner {
    Arc::new(|name, task| {
        std::thread::Builder::new()
            .name(name)
            .spawn(task)
            .map(|_| ())
    })
}

struct WorkerExitGuard {
    inner: Arc<Inner>,
}

impl Drop for WorkerExitGuard {
    fn drop(&mut self) {
        let mut state = self.inner.state.lock();
        state.spawned_workers = state.spawned_workers.saturating_sub(1);
    }
}

struct RunningPluginGuard<'a> {
    inner: &'a Inner,
    plugin_id: String,
}

impl Drop for RunningPluginGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.inner.state.lock();
        state.running.remove(&self.plugin_id);
        let has_more = state
            .queues
            .get(&self.plugin_id)
            .is_some_and(|queue| !queue.is_empty());
        if has_more && !state.is_closed {
            state.ready.push_back(self.plugin_id.clone());
            self.inner.changed.notify_one();
        } else if !has_more {
            state.queues.remove(&self.plugin_id);
        }
    }
}

fn worker_loop(inner: Arc<Inner>) {
    let _exit_guard = WorkerExitGuard {
        inner: Arc::clone(&inner),
    };
    loop {
        let (plugin_id, task) = {
            let mut state = inner.state.lock();
            loop {
                if let Some(plugin_id) = state.ready.pop_front() {
                    if let Some(task) = state
                        .queues
                        .get_mut(&plugin_id)
                        .and_then(VecDeque::pop_front)
                    {
                        state.running.insert(plugin_id.clone());
                        break (plugin_id, task);
                    }
                    state.queues.remove(&plugin_id);
                    continue;
                }
                if state.is_closed {
                    return;
                }
                state.idle_workers += 1;
                inner.changed.wait(&mut state);
                state.idle_workers = state.idle_workers.saturating_sub(1);
            }
        };

        let _running_guard = RunningPluginGuard {
            inner: &inner,
            plugin_id: plugin_id.clone(),
        };
        let job_name = task.job_name;
        let outcome = catch_unwind(AssertUnwindSafe(task.work));
        if outcome.is_err() {
            tracing::error!(
                plugin = %plugin_id,
                job = job_name,
                "an offloaded Sunrise WASM job panicked"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn per_plugin_jobs_execute_strictly_fifo_and_never_overlap() {
        let executor = WasmExecutor::with_limits(4, 16);
        let log = Arc::new(Mutex::new(Vec::<usize>::new()));
        let active = Arc::new(AtomicUsize::new(0));
        let (done_tx, done_rx) = mpsc::channel();

        for idx in 0..8 {
            let log = Arc::clone(&log);
            let active = Arc::clone(&active);
            let done_tx = done_tx.clone();
            executor
                .submit("plugin-a".to_owned(), "test", move || {
                    let prev = active.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(prev, 0, "same plugin must never run concurrently");
                    if idx == 0 {
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    log.lock().push(idx);
                    active.fetch_sub(1, Ordering::SeqCst);
                    if idx == 7 {
                        let _ = done_tx.send(());
                    }
                })
                .expect("submit");
        }

        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("all jobs should finish");
        assert_eq!(*log.lock(), vec![0, 1, 2, 3, 4, 5, 6, 7]);
    }

    #[test]
    fn different_plugins_execute_in_parallel() {
        let executor = WasmExecutor::with_limits(2, 8);
        let (a_entered_tx, a_entered_rx) = mpsc::channel();
        let (a_release_tx, a_release_rx) = mpsc::channel::<()>();
        let (b_done_tx, b_done_rx) = mpsc::channel();

        executor
            .submit("plugin-a".to_owned(), "slow", move || {
                let _ = a_entered_tx.send(());
                let _ = a_release_rx.recv();
            })
            .expect("submit a");
        a_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("plugin-a should start");

        executor
            .submit("plugin-b".to_owned(), "fast", move || {
                let _ = b_done_tx.send(());
            })
            .expect("submit b");

        b_done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("plugin-b should finish while plugin-a is blocked");
        a_release_tx.send(()).unwrap();
    }

    #[test]
    fn per_plugin_queue_bound_rejects_excess_work() {
        let executor = WasmExecutor::with_limits(1, 2);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();

        executor
            .submit("plugin-a".to_owned(), "running", move || {
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
            })
            .expect("first");
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("first running");

        executor
            .submit("plugin-a".to_owned(), "queued-1", || {})
            .expect("queued-1");
        executor
            .submit("plugin-a".to_owned(), "queued-2", || {})
            .expect("queued-2");

        let err = executor
            .submit("plugin-a".to_owned(), "queued-3", || {})
            .expect_err("queue should be full");
        assert!(matches!(err, WasmEnqueueError::QueueFull { limit: 2, .. }));

        release_tx.send(()).unwrap();
    }

    #[test]
    fn panic_in_task_releases_plugin_slot_for_subsequent_jobs() {
        let executor = WasmExecutor::with_limits(2, 8);
        let (done_tx, done_rx) = mpsc::channel();

        executor
            .submit("plugin-a".to_owned(), "panics", || {
                panic!("simulated wasm job panic");
            })
            .expect("submit panic");
        executor
            .submit("plugin-a".to_owned(), "after-panic", move || {
                let _ = done_tx.send(());
            })
            .expect("submit after panic");

        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("subsequent job should still run after panic");
    }

    #[test]
    fn spawn_failure_rolls_back_queued_task_cleanly() {
        let dropped = Arc::new(AtomicUsize::new(0));
        struct DropCounter(Arc<AtomicUsize>);
        impl Drop for DropCounter {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        let executor = WasmExecutor::with_spawner(
            2,
            8,
            Arc::new(|_, _| Err(std::io::Error::other("thread limit reached"))),
        );
        let counter = DropCounter(Arc::clone(&dropped));
        let err = executor
            .submit("plugin-a".to_owned(), "fails-spawn", move || {
                let _ = &counter;
                unreachable!("task should not run on spawn failure");
            })
            .expect_err("spawn should fail");
        assert!(matches!(err, WasmEnqueueError::SpawnFailed(_)));
        assert_eq!(dropped.load(Ordering::SeqCst), 1);

        let state = executor.inner.state.lock();
        assert!(state.queues.is_empty());
        assert!(state.ready.is_empty());
        assert_eq!(state.spawned_workers, 0);
    }
}
