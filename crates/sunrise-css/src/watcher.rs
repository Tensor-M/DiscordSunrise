use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Sender, bounded, select, unbounded};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use parking_lot::RwLock;
use sunrise_abi::css::{CompiledStylesheet, LayerOrder, ThemeImportDiagnostic};

use crate::compiler::{CompileOptions, compile_stylesheet_with_options, merge_stylesheets};
use crate::error::CssError;
use crate::legacy_theme::{AliasMap, import_legacy_theme};
use crate::matcher::SelectorIndex;
use crate::parser::ParseOptions;

pub const MAX_STYLESHEET_BYTES: usize = 16 * 1024 * 1024;

pub fn read_stylesheet_bytes(path: &Path) -> io::Result<Vec<u8>> {
    let max_bytes = MAX_STYLESHEET_BYTES as u64;
    let file = File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "stylesheet path is not a regular file",
        ));
    }
    if meta.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("stylesheet exceeds maximum size of {MAX_STYLESHEET_BYTES} bytes"),
        ));
    }
    let mut bytes = Vec::with_capacity((meta.len() as usize).min(MAX_STYLESHEET_BYTES));
    file.take(max_bytes + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_STYLESHEET_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("stylesheet exceeds maximum size of {MAX_STYLESHEET_BYTES} bytes"),
        ));
    }
    Ok(bytes)
}

pub fn read_stylesheet_string(path: &Path) -> io::Result<String> {
    let bytes = read_stylesheet_bytes(path)?;
    String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

#[derive(Debug, Clone)]
pub struct WatchSource {
    pub id: String,
    pub path: PathBuf,
    pub layer: LayerOrder,
    pub is_legacy_theme: bool,
    pub alias_map: Option<AliasMap>,
}

#[derive(Debug, Clone)]
pub struct ReloadEvent {
    pub generation: u64,
    pub compile_us: u64,
    pub rule_count: usize,
    pub diagnostics: Vec<ThemeImportDiagnostic>,
    pub stylesheets: Vec<CompiledStylesheet>,
    pub error: Option<String>,
}

enum WorkerCommand {
    ReloadNow(Sender<Result<ReloadEvent, CssError>>),
    Stop,
}

struct SharedState {
    stylesheet: RwLock<Arc<CompiledStylesheet>>,
    stylesheets: RwLock<Arc<Vec<CompiledStylesheet>>>,
    index: RwLock<Arc<SelectorIndex>>,
    generation: AtomicU64,
    last_compile_us: AtomicU64,
}

pub struct StylesheetWatcher {
    state: Arc<SharedState>,
    cmd_tx: Sender<WorkerCommand>,
    worker: Option<JoinHandle<()>>,
    _watcher: RecommendedWatcher,
}

impl StylesheetWatcher {
    pub fn start(
        sources: Vec<WatchSource>,
        debounce: Duration,
        on_reload: Option<Arc<dyn Fn(ReloadEvent) + Send + Sync>>,
    ) -> Result<Self, CssError> {
        let (initial_sheets, initial_sheet, _) = compile_sources(&sources)?;
        let initial_index = SelectorIndex::build(&initial_sheet);
        let state = Arc::new(SharedState {
            stylesheet: RwLock::new(Arc::new(initial_sheet)),
            stylesheets: RwLock::new(Arc::new(initial_sheets)),
            index: RwLock::new(Arc::new(initial_index)),
            generation: AtomicU64::new(1),
            last_compile_us: AtomicU64::new(0),
        });

        let (fs_tx, fs_rx) = unbounded::<notify::Result<Event>>();
        let mut watcher = notify::recommended_watcher(move |evt| {
            let _ = fs_tx.send(evt);
        })
        .map_err(|e| CssError::Watch(format!("failed to create file watcher: {e}")))?;

        let mut watched_dirs: HashSet<PathBuf> = HashSet::new();
        let mut target_paths: HashSet<PathBuf> = HashSet::new();
        for src in &sources {
            let abs = normalize_path(&src.path);
            target_paths.insert(abs.clone());
            if let Some(parent) = abs.parent() {
                if !parent.as_os_str().is_empty() && watched_dirs.insert(parent.to_path_buf()) {
                    watcher
                        .watch(parent, RecursiveMode::NonRecursive)
                        .map_err(|e| CssError::Watch(format!("failed to watch '{}': {e}", parent.display())))?;
                }
            }
        }

        let (cmd_tx, cmd_rx) = unbounded::<WorkerCommand>();
        let worker_state = Arc::clone(&state);
        let worker = thread::Builder::new()
            .name("sunrise-css-watch".to_owned())
            .spawn(move || {
                let mut deadline: Option<Instant> = None;
                loop {
                    let timeout = deadline.map(|d| d.saturating_duration_since(Instant::now()));
                    match timeout {
                        Some(wait) => {
                            select! {
                                recv(cmd_rx) -> msg => {
                                    match msg {
                                        Ok(WorkerCommand::Stop) | Err(_) => break,
                                        Ok(WorkerCommand::ReloadNow(reply)) => {
                                            let res = execute_reload(&sources, &worker_state, on_reload.as_ref());
                                            let _ = reply.send(res);
                                            deadline = None;
                                        }
                                    }
                                }
                                recv(fs_rx) -> evt => {
                                    match evt {
                                        Ok(fs_evt) => {
                                            if is_relevant_event(fs_evt, &target_paths) {
                                                deadline = Some(Instant::now() + debounce);
                                            }
                                        }
                                        Err(_) => break,
                                    }
                                }
                                default(wait) => {
                                    let _ = execute_reload(&sources, &worker_state, on_reload.as_ref());
                                    deadline = None;
                                }
                            }
                        }
                        None => {
                            select! {
                                recv(cmd_rx) -> msg => {
                                    match msg {
                                        Ok(WorkerCommand::Stop) | Err(_) => break,
                                        Ok(WorkerCommand::ReloadNow(reply)) => {
                                            let res = execute_reload(&sources, &worker_state, on_reload.as_ref());
                                            let _ = reply.send(res);
                                        }
                                    }
                                }
                                recv(fs_rx) -> evt => {
                                    match evt {
                                        Ok(fs_evt) => {
                                            if is_relevant_event(fs_evt, &target_paths) {
                                                deadline = Some(Instant::now() + debounce);
                                            }
                                        }
                                        Err(_) => break,
                                    }
                                }
                            }
                        }
                    }
                }
            })
            .map_err(|e| CssError::Watch(format!("failed to spawn watcher thread: {e}")))?;

        Ok(Self {
            state,
            cmd_tx,
            worker: Some(worker),
            _watcher: watcher,
        })
    }

    pub fn snapshot(&self) -> Arc<CompiledStylesheet> {
        Arc::clone(&self.state.stylesheet.read())
    }

    pub fn stylesheets_snapshot(&self) -> Arc<Vec<CompiledStylesheet>> {
        Arc::clone(&self.state.stylesheets.read())
    }

    pub fn index(&self) -> Arc<SelectorIndex> {
        Arc::clone(&self.state.index.read())
    }

    pub fn generation(&self) -> u64 {
        self.state.generation.load(Ordering::Acquire)
    }

    pub fn last_compile_us(&self) -> u64 {
        self.state.last_compile_us.load(Ordering::Acquire)
    }

    pub fn reload_now(&self) -> Result<ReloadEvent, CssError> {
        let (tx, rx) = bounded(1);
        self.cmd_tx
            .send(WorkerCommand::ReloadNow(tx))
            .map_err(|_| CssError::Watch("watcher worker stopped".to_owned()))?;
        rx.recv()
            .map_err(|_| CssError::Watch("watcher worker dropped reply".to_owned()))?
    }
}

impl Drop for StylesheetWatcher {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(WorkerCommand::Stop);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

pub struct FolderWatcher {
    _watcher: RecommendedWatcher,
}

pub fn watch_folder(
    folder: &Path,
    wait: Duration,
    on_change: impl Fn() + Send + 'static,
) -> Result<FolderWatcher, CssError> {
    let (sender, changes) = unbounded::<()>();
    let is_change = |event: &Event| !matches!(event.kind, EventKind::Access(_));
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
        if event.as_ref().map_or(true, is_change) {
            let _ = sender.send(());
        }
    })
    .map_err(|e| CssError::Watch(format!("failed to create file watcher: {e}")))?;
    watcher
        .watch(folder, RecursiveMode::Recursive)
        .map_err(|e| CssError::Watch(format!("failed to watch '{}': {e}", folder.display())))?;
    thread::Builder::new()
        .name("sunrise-themes".to_owned())
        .spawn(move || {
            while changes.recv().is_ok() {
                while changes.recv_timeout(wait).is_ok() {}
                on_change();
            }
        })
        .map_err(|e| CssError::Watch(format!("failed to spawn watcher thread: {e}")))?;
    Ok(FolderWatcher { _watcher: watcher })
}

fn execute_reload(
    sources: &[WatchSource],
    state: &SharedState,
    on_reload: Option<&Arc<dyn Fn(ReloadEvent) + Send + Sync>>,
) -> Result<ReloadEvent, CssError> {
    let start = Instant::now();
    match compile_sources(sources) {
        Ok((sheets, sheet, compile_us)) => {
            let index = SelectorIndex::build(&sheet);
            let rule_count = sheet.rules.len();
            let diagnostics = sheet.diagnostics.clone();
            {
                let mut sheet_guard = state.stylesheet.write();
                let mut sheets_guard = state.stylesheets.write();
                let mut idx_guard = state.index.write();
                *sheet_guard = Arc::new(sheet);
                *sheets_guard = Arc::new(sheets.clone());
                *idx_guard = Arc::new(index);
            }
            let next_gen = state.generation.fetch_add(1, Ordering::Release) + 1;
            let total_us = compile_us.max(start.elapsed().as_micros() as u64);
            state.last_compile_us.store(total_us, Ordering::Release);
            let event = ReloadEvent {
                generation: next_gen,
                compile_us: total_us,
                rule_count,
                diagnostics,
                stylesheets: sheets,
                error: None,
            };
            if let Some(cb) = on_reload {
                cb(event.clone());
            }
            Ok(event)
        }
        Err(err) => {
            tracing::warn!(error = %err, "stylesheet reload failed; retaining previous snapshot");
            let event = ReloadEvent {
                generation: state.generation.load(Ordering::Acquire),
                compile_us: start.elapsed().as_micros() as u64,
                rule_count: state.stylesheet.read().rules.len(),
                diagnostics: Vec::new(),
                stylesheets: Vec::new(),
                error: Some(err.to_string()),
            };
            if let Some(cb) = on_reload {
                cb(event.clone());
            }
            Err(err)
        }
    }
}

fn compile_sources(
    sources: &[WatchSource],
) -> Result<(Vec<CompiledStylesheet>, CompiledStylesheet, u64), CssError> {
    let start = Instant::now();
    let mut compiled = Vec::with_capacity(sources.len());
    for src in sources {
        let content = read_stylesheet_string(&src.path)
            .map_err(|e| CssError::Io(format!("failed to read '{}': {e}", src.path.display())))?;
        let base_dir = src.path.parent();
        let sheet = if src.is_legacy_theme {
            import_legacy_theme(&content, &src.id, src.alias_map.as_ref(), base_dir)
        } else {
            compile_stylesheet_with_options(
                &content,
                &CompileOptions {
                    id: &src.id,
                    default_layer: src.layer,
                    base_dir,
                    initial_vars: None,
                    parse_options: ParseOptions::default(),
                    load_fonts: true,
                    metadata: None,
                },
            )
        };
        compiled.push(sheet);
    }
    let merged = if compiled.len() == 1 {
        compiled[0].clone()
    } else {
        merge_stylesheets(&compiled, "watched-bundle")
    };
    Ok((compiled, merged, start.elapsed().as_micros() as u64))
}

fn is_relevant_event(evt: Result<Event, notify::Error>, targets: &HashSet<PathBuf>) -> bool {
    let Ok(event) = evt else {
        return false;
    };
    match event.kind {
        EventKind::Modify(_) | EventKind::Create(_) | EventKind::Remove(_) => {}
        _ => return false,
    }
    event.paths.iter().any(|p| {
        let norm = normalize_path(p);
        targets.contains(&norm)
            || targets
                .iter()
                .any(|t| t.file_name().is_some() && t.file_name() == norm.file_name() && t.parent() == norm.parent())
    })
}

fn normalize_path(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        }
    })
}
