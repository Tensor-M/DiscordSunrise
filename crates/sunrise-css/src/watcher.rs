use std::collections::HashSet;
use std::fs;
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
    stylesheet: RwLock<Option<(u64, Arc<CompiledStylesheet>)>>,
    stylesheets: RwLock<(u64, Arc<Vec<CompiledStylesheet>>)>,
    index: RwLock<Option<(u64, Arc<SelectorIndex>)>>,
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
        let (initial_sheets, _) = compile_sources(&sources)?;
        let state = Arc::new(SharedState {
            stylesheet: RwLock::new(None),
            stylesheets: RwLock::new((1, Arc::new(initial_sheets))),
            index: RwLock::new(None),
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
                                            let res = execute_reload(&sources, &worker_state, on_reload.as_ref(), true)
                                                .map(|evt| evt.expect("ReloadNow always returns ReloadEvent"));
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
                                    let _ = execute_reload(&sources, &worker_state, on_reload.as_ref(), false);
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
                                            let res = execute_reload(&sources, &worker_state, on_reload.as_ref(), true)
                                                .map(|evt| evt.expect("ReloadNow always returns ReloadEvent"));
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

    fn snapshot_with_generation(&self) -> (u64, Arc<CompiledStylesheet>) {
        let (sheet_gen, sheets) = {
            let guard = self.state.stylesheets.read();
            (guard.0, Arc::clone(&guard.1))
        };
        if let Some((cached_gen, cached)) = self.state.stylesheet.read().as_ref() {
            if *cached_gen == sheet_gen {
                return (sheet_gen, Arc::clone(cached));
            }
        }
        let merged = Arc::new(merge_watched_stylesheets(&sheets));
        let mut sheet_guard = self.state.stylesheet.write();
        if let Some((cached_gen, cached)) = sheet_guard.as_ref() {
            if *cached_gen == sheet_gen {
                return (sheet_gen, Arc::clone(cached));
            }
        }
        if self.state.generation.load(Ordering::Acquire) == sheet_gen {
            *sheet_guard = Some((sheet_gen, Arc::clone(&merged)));
        }
        (sheet_gen, merged)
    }

    pub fn snapshot(&self) -> Arc<CompiledStylesheet> {
        self.snapshot_with_generation().1
    }

    pub fn stylesheets_snapshot(&self) -> Arc<Vec<CompiledStylesheet>> {
        Arc::clone(&self.state.stylesheets.read().1)
    }

    pub fn index(&self) -> Arc<SelectorIndex> {
        let current_gen = self.state.generation.load(Ordering::Acquire);
        if let Some((cached_gen, cached)) = self.state.index.read().as_ref() {
            if *cached_gen == current_gen {
                return Arc::clone(cached);
            }
        }
        let (sheet_gen, sheet) = self.snapshot_with_generation();
        if let Some((cached_gen, cached)) = self.state.index.read().as_ref() {
            if *cached_gen == sheet_gen {
                return Arc::clone(cached);
            }
        }
        let built = Arc::new(SelectorIndex::build(&sheet));
        let mut idx_guard = self.state.index.write();
        if let Some((cached_gen, cached)) = idx_guard.as_ref() {
            if *cached_gen == sheet_gen {
                return Arc::clone(cached);
            }
        }
        if self.state.generation.load(Ordering::Acquire) == sheet_gen {
            *idx_guard = Some((sheet_gen, Arc::clone(&built)));
        }
        built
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
    return_event: bool,
) -> Result<Option<ReloadEvent>, CssError> {
    let start = Instant::now();
    match compile_sources(sources) {
        Ok((sheets, compile_us)) => {
            let emit_event = return_event || on_reload.is_some();
            let (rule_count, diagnostics) = if emit_event {
                (watched_rule_count(&sheets), collect_watched_diagnostics(&sheets))
            } else {
                (0, Vec::new())
            };
            let (sheets_for_state, sheets_for_event) = if emit_event {
                (Arc::new(sheets.clone()), Some(sheets))
            } else {
                (Arc::new(sheets), None)
            };
            let next_gen = {
                let mut sheets_guard = state.stylesheets.write();
                let mut sheet_guard = state.stylesheet.write();
                let mut idx_guard = state.index.write();
                let next_gen = state.generation.fetch_add(1, Ordering::AcqRel) + 1;
                *sheets_guard = (next_gen, sheets_for_state);
                *sheet_guard = None;
                *idx_guard = None;
                next_gen
            };
            let total_us = compile_us.max(start.elapsed().as_micros() as u64);
            state.last_compile_us.store(total_us, Ordering::Release);
            if !emit_event {
                return Ok(None);
            }
            let event = ReloadEvent {
                generation: next_gen,
                compile_us: total_us,
                rule_count,
                diagnostics,
                stylesheets: sheets_for_event.unwrap_or_default(),
                error: None,
            };
            if return_event {
                if let Some(cb) = on_reload {
                    cb(event.clone());
                }
                Ok(Some(event))
            } else {
                if let Some(cb) = on_reload {
                    cb(event);
                }
                Ok(None)
            }
        }
        Err(err) => {
            tracing::warn!(error = %err, "stylesheet reload failed; retaining previous snapshot");
            if let Some(cb) = on_reload {
                let rule_count = watched_rule_count(&state.stylesheets.read().1);
                let event = ReloadEvent {
                    generation: state.generation.load(Ordering::Acquire),
                    compile_us: start.elapsed().as_micros() as u64,
                    rule_count,
                    diagnostics: Vec::new(),
                    stylesheets: Vec::new(),
                    error: Some(err.to_string()),
                };
                cb(event);
            }
            Err(err)
        }
    }
}

fn compile_sources(sources: &[WatchSource]) -> Result<(Vec<CompiledStylesheet>, u64), CssError> {
    let start = Instant::now();
    let mut compiled = Vec::with_capacity(sources.len());
    for src in sources {
        let content = fs::read_to_string(&src.path)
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
    Ok((compiled, start.elapsed().as_micros() as u64))
}

fn merge_watched_stylesheets(sheets: &[CompiledStylesheet]) -> CompiledStylesheet {
    if sheets.len() == 1 {
        sheets[0].clone()
    } else {
        merge_stylesheets(sheets, "watched-bundle")
    }
}

fn watched_rule_count(sheets: &[CompiledStylesheet]) -> usize {
    sheets.iter().map(|sheet| sheet.rules.len()).sum()
}

fn collect_watched_diagnostics(sheets: &[CompiledStylesheet]) -> Vec<ThemeImportDiagnostic> {
    if sheets.len() <= 1 {
        return sheets.first().map(|sheet| sheet.diagnostics.clone()).unwrap_or_default();
    }
    let mut indices: Vec<usize> = (0..sheets.len()).collect();
    indices.sort_by_key(|&i| (sheets[i].layer_order, i));
    let total_len: usize = sheets.iter().map(|sheet| sheet.diagnostics.len()).sum();
    let mut diagnostics = Vec::with_capacity(total_len);
    for idx in indices {
        diagnostics.extend(sheets[idx].diagnostics.iter().cloned());
    }
    diagnostics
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
