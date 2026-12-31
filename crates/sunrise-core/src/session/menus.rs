use super::*;
use std::collections::{BTreeSet, VecDeque};
use std::sync::mpsc;
use sunrise_abi::{ContextMenuItemSpec, MenuTarget, MenuType};

const TIME_LIMIT: Duration = Duration::from_millis(50);
const MAX_MISSES: usize = 3;
const MIN_WORKERS: usize = 4;
const MAX_WORKERS: usize = 8;
const DM: u8 = 1;

type FilterJob = Box<dyn FnOnce() + Send + 'static>;

#[derive(Default)]
struct QueueState {
    jobs: VecDeque<FilterJob>,
    closed: bool,
}

struct MenuFilterPool {
    shared: Arc<(Mutex<QueueState>, Condvar)>,
    workers: Vec<std::thread::JoinHandle<()>>,
}

impl MenuFilterPool {
    fn new(threads_spawned: &AtomicU64) -> Self {
        let count = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(MIN_WORKERS)
            .clamp(MIN_WORKERS, MAX_WORKERS);
        let shared = Arc::new((Mutex::new(QueueState::default()), Condvar::new()));
        let mut workers = Vec::with_capacity(count);
        for index in 0..count {
            let shared = Arc::clone(&shared);
            let name = format!("sunrise-menu-{index}");
            if let Ok(handle) = std::thread::Builder::new().name(name).spawn(move || loop {
                let job = {
                    let (lock, cv) = &*shared;
                    let mut state = lock.lock();
                    while state.jobs.is_empty() && !state.closed {
                        cv.wait(&mut state);
                    }
                    if state.closed {
                        break;
                    }
                    state.jobs.pop_front()
                };
                if let Some(job) = job {
                    job();
                }
            }) {
                threads_spawned.fetch_add(1, Ordering::Relaxed);
                workers.push(handle);
            }
        }
        Self { shared, workers }
    }

    fn submit(&self, job: FilterJob) {
        let (lock, cv) = &*self.shared;
        let mut state = lock.lock();
        if !state.closed {
            state.jobs.push_back(job);
            cv.notify_one();
        }
    }
}

impl Drop for MenuFilterPool {
    fn drop(&mut self) {
        {
            let (lock, cv) = &*self.shared;
            let mut state = lock.lock();
            state.closed = true;
            state.jobs.clear();
            cv.notify_all();
        }
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

#[derive(Default)]
struct FilterState {
    misses: BTreeMap<String, usize>,
    in_flight: BTreeSet<String>,
}

struct InFlightGuard {
    state: Arc<Mutex<FilterState>>,
    plugin_id: String,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.state.lock().in_flight.remove(&self.plugin_id);
    }
}

enum AcquireResult {
    Acquired(InFlightGuard),
    InFlight,
    Slow,
}

#[derive(Default)]
pub(super) struct MenuFilters {
    state: Arc<Mutex<FilterState>>,
    pool: OnceLock<MenuFilterPool>,
    threads_spawned: AtomicU64,
}

impl MenuFilters {
    pub(super) fn forget(&self, plugin_id: &str) {
        self.state.lock().misses.remove(plugin_id);
    }

    pub(super) fn threads_spawned(&self) -> u64 {
        self.threads_spawned.load(Ordering::Acquire)
    }

    fn try_acquire(&self, plugin_id: &str) -> AcquireResult {
        let mut state = self.state.lock();
        if state.misses.get(plugin_id).is_some_and(|misses| *misses >= MAX_MISSES) {
            return AcquireResult::Slow;
        }
        if !state.in_flight.insert(plugin_id.to_owned()) {
            return AcquireResult::InFlight;
        }
        AcquireResult::Acquired(InFlightGuard {
            state: Arc::clone(&self.state),
            plugin_id: plugin_id.to_owned(),
        })
    }

    fn pool(&self) -> &MenuFilterPool {
        self.pool.get_or_init(|| MenuFilterPool::new(&self.threads_spawned))
    }

    fn note(&self, plugin_id: &str, was_in_time: bool) {
        if was_in_time {
            return self.forget(plugin_id);
        }
        let mut state = self.state.lock();
        let misses = state.misses.entry(plugin_id.to_owned()).or_default();
        *misses += 1;
        if *misses == MAX_MISSES {
            tracing::warn!(
                plugin_id,
                "a plugin is too slow for menus, so its items stay away until it starts again"
            );
        }
    }
}

impl SunriseCoreSession {
    #[doc(hidden)]
    pub fn menu_filter_threads_spawned(&self) -> u64 {
        self.menu_filters.threads_spawned()
    }

    pub fn fit_menu_items(
        &self,
        target: MenuTarget,
        items: Vec<ContextMenuItemSpec>,
    ) -> (MenuTarget, Vec<ContextMenuItemSpec>) {
        let target = self.complete_target(target);
        let items: Vec<_> =
            items.into_iter().filter(|item| item.menus.contains(&target.menu)).collect();
        let mut grouped: BTreeMap<String, Vec<(usize, ContextMenuItemSpec)>> = BTreeMap::new();
        let mut fitting: Vec<Option<ContextMenuItemSpec>> = Vec::with_capacity(items.len());
        for (at, item) in items.into_iter().enumerate() {
            if !item.has_filter {
                fitting.push(Some(item));
                continue;
            }
            fitting.push(None);
            grouped.entry(item.plugin_id.clone()).or_default().push((at, item));
        }
        if grouped.is_empty() {
            return (target, fitting.into_iter().flatten().collect());
        }

        let mut to_dispatch = Vec::with_capacity(grouped.len());
        for (plugin_id, plugin_items) in grouped {
            match self.menu_filters.try_acquire(&plugin_id) {
                AcquireResult::Acquired(guard) => {
                    to_dispatch.push((plugin_id, plugin_items, guard));
                }
                AcquireResult::InFlight => {
                    self.menu_filters.note(&plugin_id, false);
                }
                AcquireResult::Slow => {}
            }
        }
        if to_dispatch.is_empty() {
            return (target, fitting.into_iter().flatten().collect());
        }

        let target_json: Arc<str> =
            Arc::from(serde_json::to_string(&target).unwrap_or_default());
        let pool = self.menu_filters.pool();
        let deadline = Instant::now() + TIME_LIMIT;
        let (answer, answers) = mpsc::channel();
        let mut pending: BTreeSet<String> = BTreeSet::new();
        for (plugin_id, plugin_items, guard) in to_dispatch {
            pending.insert(plugin_id.clone());
            let (runtime, answer, target_json) =
                (self.runtime.clone(), answer.clone(), Arc::clone(&target_json));
            pool.submit(Box::new(move || {
                let _guard = guard;
                let (indices, specs): (Vec<usize>, Vec<ContextMenuItemSpec>) =
                    plugin_items.into_iter().unzip();
                let batch =
                    runtime.fit_menu_items(&plugin_id, specs, target, &target_json, deadline);
                drop(_guard);
                let _ = answer.send((plugin_id, indices, batch));
            }));
        }
        drop(answer);

        while !pending.is_empty() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let Ok((plugin_id, indices, batch)) = answers.recv_timeout(remaining) else {
                break;
            };
            pending.remove(&plugin_id);
            self.menu_filters.note(&plugin_id, true);
            match batch {
                Ok(results) => {
                    for (at, fits) in indices.into_iter().zip(results) {
                        match fits {
                            Ok(item) => fitting[at] = item,
                            Err(err) => {
                                self.bridge.log_plugin(&plugin_id, "error", &err.to_string());
                            }
                        }
                    }
                }
                Err(err) => self.bridge.log_plugin(&plugin_id, "error", &err.to_string()),
            }
        }
        for plugin_id in pending {
            self.menu_filters.note(&plugin_id, false);
        }
        (target, fitting.into_iter().flatten().collect())
    }

    fn complete_target(&self, mut target: MenuTarget) -> MenuTarget {
        let store = self.bridge.shadow_store();
        if let Some(message) = target.message_id.and_then(|id| store.get_message(id)) {
            target.user_id = target.user_id.or(Some(message.author_id));
        }
        if let Some(channel) = target.channel_id.and_then(|id| store.get_channel(id)) {
            target.guild_id = target.guild_id.or(channel.guild_id);
            if let (MenuType::Channel, DM, [person]) =
                (target.menu, channel.channel_type, &channel.recipient_ids[..])
            {
                target.menu = MenuType::User;
                target.user_id = Some(*person);
            }
        }
        target
    }
}
