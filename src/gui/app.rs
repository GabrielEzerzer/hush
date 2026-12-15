//! The window's views: home (search and recent projects), one project's secrets, and adding a secret. The vault key
//! and every decrypted value live only in `Open` and the views, which are dropped whenever the window hides.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use egui::text::{CCursor, CCursorRange, LayoutJob};
use egui::text_edit::TextEditState;
use egui::{
    self, Align, Align2, Color32, Event, FocusDirection, Id, Key, Layout, Margin, Modifiers, Rect, Response, RichText,
    ScrollArea, Sense, Shape, Stroke, StrokeKind, TextEdit, TextFormat, Ui, UiBuilder, Vec2, ViewportCommand,
    WidgetInfo, WidgetType, pos2, vec2,
};
use hushvault::monogram::{self, Mark};
use hushvault::names::{check_case_clash, check_path_name, check_secret_name, check_secret_value, is_prod};
use hushvault::search::{self, Hit};
use hushvault::vault::{self, Usage, Vault};
use hushvault::{clip, crypto, generate, groups};
use zeroize::Zeroizing;

use crate::look::{self, Icon, palette, scale};
use crate::preferences::Preferences;
use crate::window::{self, Window};

const TICK: Duration = Duration::from_millis(1500);
const NOTICE: Duration = Duration::from_secs(4);
const BLANK_PASSES: u8 = 2;
const SEARCH: &str = "search";
const ADD_PROJECT: &str = "add-project";
const ADD_NAME: &str = "add-name";
const ADD_VALUE: &str = "add-value";
const DELETE_NAME: &str = "delete-name";
const LIST_GAP: f32 = 14.0;

pub struct Shared {
    ctx: egui::Context,
    window: Window,
    showing: AtomicBool,
    just_shown: AtomicBool,
    hide: AtomicBool,
}

impl Shared {
    pub fn new(ctx: egui::Context, window: Window, showing: bool) -> Arc<Shared> {
        Arc::new(Shared {
            ctx,
            window,
            showing: AtomicBool::new(showing),
            just_shown: AtomicBool::new(showing),
            hide: AtomicBool::new(false),
        })
    }

    pub fn summon(&self) {
        if !self.showing.swap(true, Ordering::SeqCst) {
            self.just_shown.store(true, Ordering::SeqCst);
        }
        self.window.show(&self.ctx);
    }

    #[cfg(not(windows))]
    pub fn toggle(&self) {
        if self.showing.load(Ordering::SeqCst) {
            self.request_hide();
        } else {
            self.summon();
        }
    }

    pub fn request_hide(&self) {
        if self.showing.load(Ordering::SeqCst) {
            self.hide.store(true, Ordering::SeqCst);
            self.ctx.request_repaint();
        }
    }
}

struct Open {
    vault: Vault,
    home: PathBuf,
    projects: Vec<String>,
    envs: BTreeMap<String, Vec<String>>,
    secrets: Vec<(String, String)>,
    secret_env: BTreeMap<(String, String), String>,
    usage: Usage,
    recent: Vec<String>,
    earlier: Vec<String>,
    marks: BTreeMap<String, Mark>,
}

impl Open {
    fn load(home: &Path) -> Result<Open> {
        let vault = Vault::open(home.to_path_buf())?;
        let mut projects = Vec::new();
        let mut envs = BTreeMap::new();
        let mut secret_env: BTreeMap<(String, String), String> = BTreeMap::new();
        for (project, project_envs) in vault::projects(home)? {
            for env in &project_envs {
                let Ok(Some(found)) = vault.read_names(&project, env) else {
                    continue;
                };
                for name in found {
                    secret_env
                        .entry((project.clone(), name))
                        .and_modify(|e| {
                            if env == "dev" {
                                e.clone_from(env);
                            }
                        })
                        .or_insert_with(|| env.clone());
                }
            }
            projects.push(project.clone());
            envs.insert(project, project_envs);
        }
        let usage = vault.last_used().unwrap_or_default();
        let (recent, earlier) = arrange_owned(&projects, &usage);
        Ok(Open {
            vault,
            home: home.to_path_buf(),
            marks: monogram::assign(&projects),
            projects,
            envs,
            secrets: secret_env.keys().cloned().collect(),
            secret_env,
            usage,
            recent,
            earlier,
        })
    }

    fn counts(&self, project: &str) -> Result<Vec<(String, Option<usize>)>> {
        let (_, envs) = vault::projects(&self.home)?
            .into_iter()
            .find(|(name, _)| name == project)
            .with_context(|| format!("no project '{project}' in the vault"))?;
        let count = |env: &String| self.names(project, env).ok().map(|names| names.len());
        Ok(envs.into_iter().map(|env| (env.clone(), count(&env))).collect())
    }

    fn refresh_groups(&mut self) {
        (self.recent, self.earlier) = arrange_owned(&self.projects, &self.usage);
    }

    fn names(&self, project: &str, env: &str) -> Result<Vec<String>> {
        Ok(self.vault.read_names(project, env)?.unwrap_or_default())
    }

    fn value(&mut self, project: &str, env: &str, name: &str) -> Result<Zeroizing<String>> {
        let mut secrets = self.vault.read(project, env)?.unwrap_or_default();
        let value = secrets
            .remove(name)
            .with_context(|| format!("{name} is no longer in {project}/{env}"))?;
        drop(secrets);
        if self.vault.record_use(project, env, [name]).is_ok() {
            self.usage = self.vault.last_used().unwrap_or_default();
            self.refresh_groups();
        }
        Ok(value)
    }
}

fn arrange_owned(projects: &[String], usage: &Usage) -> (Vec<String>, Vec<String>) {
    let (recent, earlier) = groups::arrange(projects, usage);
    (
        recent.into_iter().map(str::to_owned).collect(),
        earlier.into_iter().map(str::to_owned).collect(),
    )
}

struct ProjectView {
    mark: Mark,
    project: String,
    envs: Vec<String>,
    env: String,
    names: Vec<String>,
    revealed: BTreeMap<String, Zeroizing<String>>,
    highlight: Option<String>,
    opening: bool,
    copied: BTreeMap<String, Instant>,
    deleting: Option<String>,
}

impl ProjectView {
    fn switch_env(&mut self, env: String, names: Vec<String>) {
        self.names = names;
        self.env = env;
        self.opening = true;
        self.revealed.clear();
        self.copied.clear();
        self.highlight = None;
        self.deleting = None;
    }

    fn awaits(&self, name: &str) -> bool {
        self.deleting.as_deref() == Some(name)
    }

    fn delete(&mut self, name: &str, remove: impl FnOnce(&str, &str) -> Result<()>) -> Result<bool> {
        if !self.awaits(name) {
            return Ok(false);
        }
        remove(&self.project, &self.env)?;
        self.names.retain(|n| n != name);
        self.revealed.remove(name);
        self.copied.remove(name);
        self.deleting = None;
        Ok(true)
    }

    fn finish_copy(
        &mut self,
        project: &str,
        env: &str,
        name: String,
        result: Result<(), String>,
    ) -> Result<(), String> {
        if self.project == project && self.env == env {
            result?;
            self.copied.insert(name, Instant::now());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Project,
    Name,
    Value,
    Save,
}

struct AddView {
    project: String,
    name: String,
    value: Zeroizing<String>,
    reveal: bool,
    picking: bool,
    selected: usize,
    error: Option<(Field, String, Instant)>,
    focus: Option<Field>,
}

impl AddView {
    fn new() -> AddView {
        AddView {
            project: String::new(),
            name: String::new(),
            value: Zeroizing::new(String::with_capacity(1024)),
            reveal: false,
            picking: false,
            selected: 0,
            error: None,
            focus: Some(Field::Project),
        }
    }
}

struct DeleteView {
    view: ProjectView,
    counts: Vec<(String, Option<usize>)>,
    typed: String,
    focus: bool,
}

enum View {
    Display,
    Home,
    Project(ProjectView),
    Add(AddView),
    Delete(DeleteView),
}

impl View {
    fn depth(&self) -> u8 {
        match self {
            View::Home => 0,
            View::Display | View::Add(_) => 1,
            View::Project(_) => 2,
            View::Delete(_) => 3,
        }
    }

    fn step_back(&mut self) -> bool {
        match std::mem::replace(self, View::Home) {
            View::Delete(delete) => *self = View::Project(delete.view),
            View::Project(view) if view.deleting.is_some() => {
                *self = View::Project(ProjectView { deleting: None, ..view });
            }
            other => {
                *self = other;
                return false;
            }
        }
        true
    }
}

enum Action {
    Display,
    OpenProject {
        project: String,
        env: Option<String>,
        highlight: Option<String>,
    },
    OpenAdd,
    Home,
    Env(String),
    Reveal(String),
    Copy(String),
    Generate,
    Save,
    Back,
    DeleteSecret(String),
    OpenDelete,
    DeleteProject,
}

type Copied = (String, String, String, Result<(), String>);

pub struct App {
    preferences: Preferences,
    shared: Arc<Shared>,
    home: Result<PathBuf, String>,
    open: Option<Open>,
    problem: Option<String>,
    view: View,
    drawn_depth: u8,
    entering: Option<(f64, f32)>,
    query: String,
    selected: usize,
    focus_search: bool,
    had_focus: bool,
    focus_started: Option<Instant>,
    painted: bool,
    blanking: u8,
    notice: Option<(String, Instant)>,
    copy_done: (mpsc::Sender<Copied>, mpsc::Receiver<Copied>),
}

impl App {
    pub fn new(shared: Arc<Shared>, home: Result<PathBuf, String>, preferences: Preferences) -> App {
        App {
            preferences,
            shared,
            home,
            open: None,
            problem: None,
            view: View::Home,
            drawn_depth: 0,
            entering: None,
            query: String::new(),
            selected: 0,
            focus_search: true,
            had_focus: false,
            focus_started: None,
            painted: false,
            blanking: 0,
            notice: None,
            copy_done: mpsc::channel(),
        }
    }

    fn on_show(&mut self) {
        self.view = View::Home;
        (self.drawn_depth, self.entering) = (0, None);
        self.query.clear();
        self.selected = 0;
        self.focus_search = true;
        self.had_focus = false;
        self.notice = None;
        self.load();
    }

    fn load(&mut self) {
        let loaded = match &self.home {
            Ok(home) => Open::load(home).map_err(|e| format!("{e:#}")),
            Err(e) => Err(e.clone()),
        };
        (self.open, self.problem) = match loaded {
            Ok(open) => (Some(open), None),
            Err(e) => (None, Some(e)),
        };
    }

    fn hide(&mut self, ctx: &egui::Context) {
        self.shared.showing.store(false, Ordering::SeqCst);
        self.shared.just_shown.store(false, Ordering::SeqCst);
        self.view = View::Home;
        self.open = None;
        self.query.clear();
        ctx.memory_mut(|m| m.data = Default::default());
        self.focus_started = None;
        self.notice = None;
        self.blanking = BLANK_PASSES;
    }

    fn apply(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::Display => self.view = View::Display,
            Action::OpenProject {
                project,
                env,
                highlight,
            } => {
                let Some(open) = &self.open else { return };
                let env = env.unwrap_or_else(|| default_env(&open.envs, &project).to_owned());
                match open.names(&project, &env) {
                    Ok(names) => {
                        let mut envs = open.envs.get(&project).cloned().unwrap_or_default();
                        if !envs.contains(&env) {
                            envs.push(env.clone());
                            envs.sort();
                        }
                        self.view = View::Project(ProjectView {
                            mark: open
                                .marks
                                .get(&project)
                                .copied()
                                .unwrap_or_else(|| Mark::for_name(&project)),
                            project,
                            envs,
                            env,
                            names,
                            revealed: BTreeMap::new(),
                            opening: true,
                            highlight,
                            copied: BTreeMap::new(),
                            deleting: None,
                        });
                    }
                    Err(e) => self.notice = Some((format!("{e:#}"), Instant::now())),
                }
            }
            Action::OpenAdd => {
                if self.open.is_some() {
                    self.view = View::Add(AddView::new());
                }
            }
            Action::Home => {
                self.notice = None;
                self.view = View::Home;
                self.focus_search = true;
                ctx.data_mut(|d| d.remove::<TextEditState>(Id::new(ADD_VALUE)));
            }
            Action::Env(env) => {
                let Some(open) = self.open.as_mut() else { return };
                if let View::Project(view) = &mut self.view {
                    match open.names(&view.project, &env) {
                        Ok(names) => {
                            self.notice = None;
                            view.switch_env(env, names);
                        }
                        Err(e) => self.notice = Some((format!("{e:#}"), Instant::now())),
                    }
                }
            }
            Action::Reveal(name) => {
                let Some(open) = self.open.as_mut() else { return };
                if let View::Project(view) = &mut self.view
                    && view.revealed.remove(&name).is_none()
                {
                    match open.value(&view.project, &view.env, &name) {
                        Ok(value) => {
                            view.revealed.insert(name, value);
                        }
                        Err(e) => self.notice = Some((format!("{e:#}"), Instant::now())),
                    }
                }
            }
            Action::Copy(name) => {
                let Some(open) = self.open.as_mut() else { return };
                if let View::Project(view) = &self.view {
                    copy_in_background(
                        ctx,
                        &open.home,
                        &view.project,
                        &view.env,
                        name,
                        self.copy_done.0.clone(),
                    );
                }
            }
            Action::Generate => {
                if let View::Add(add) = &mut self.view {
                    let fresh = generate::generate(crypto::random_byte);
                    add.value.clear();
                    add.value.push_str(&fresh);
                    add.reveal = true;
                    move_cursor_to_end(ctx, ADD_VALUE, add.value.chars().count());
                }
            }
            Action::Save => {
                let Some(open) = self.open.as_mut() else { return };
                if let View::Add(add) = &mut self.view {
                    match save(open, add) {
                        Ok((project, name)) => {
                            ctx.data_mut(|d| d.remove::<TextEditState>(Id::new(ADD_VALUE)));
                            if let Ok(fresh) = Open::load(&open.home) {
                                *open = fresh;
                            }
                            self.apply(
                                ctx,
                                Action::OpenProject {
                                    project,
                                    env: Some("dev".to_owned()),
                                    highlight: Some(name),
                                },
                            );
                        }
                        Err((field, message)) => add.error = Some((field, message, Instant::now())),
                    }
                }
            }
            Action::Back => {
                self.notice = None;
                self.view.step_back();
            }
            Action::DeleteSecret(name) => {
                let Some(open) = &self.open else { return };
                if let View::Project(view) = &mut self.view {
                    let deleted = view.delete(&name, |project, env| {
                        open.vault.remove(project, env, &name)?;
                        let _ = open.vault.forget_use(project, env, [name.as_str()]);
                        Ok(())
                    });
                    match deleted {
                        Ok(true) => {
                            self.notice = None;
                            self.load();
                        }
                        Ok(false) => {}
                        Err(e) => self.notice = Some((format!("{e:#}"), Instant::now())),
                    }
                }
            }
            Action::OpenDelete => {
                let Some(open) = &self.open else { return };
                let View::Project(view) = &self.view else { return };
                let counts = match open.counts(&view.project) {
                    Ok(counts) => counts,
                    Err(e) => {
                        self.notice = Some((format!("{e:#}"), Instant::now()));
                        return;
                    }
                };
                self.notice = None;
                if let View::Project(mut view) = std::mem::replace(&mut self.view, View::Home) {
                    view.revealed.clear();
                    view.deleting = None;
                    self.view = View::Delete(DeleteView {
                        view,
                        counts,
                        typed: String::new(),
                        focus: true,
                    });
                }
            }
            Action::DeleteProject => {
                let Some(open) = &self.open else { return };
                if let View::Delete(delete) = &self.view {
                    let deleted = vault::delete_project(&open.home, &delete.view.project);
                    self.load();
                    match deleted {
                        Ok(()) => self.apply(ctx, Action::Home),
                        Err(e) => {
                            if let (View::Delete(delete), Some(open)) = (&mut self.view, &self.open)
                                && let Ok(counts) = open.counts(&delete.view.project)
                            {
                                delete.counts = counts;
                            }
                            self.notice = Some((format!("{e:#}"), Instant::now()));
                        }
                    }
                }
            }
        }
    }
}

fn save(open: &Open, add: &mut AddView) -> std::result::Result<(String, String), (Field, String)> {
    let project = add.project.trim().to_owned();
    let name = add.name.trim().to_owned();
    check_path_name("project", &project).map_err(|e| (Field::Project, e.to_string()))?;
    check_secret_name(&name).map_err(|e| (Field::Name, e.to_string()))?;
    if add.value.is_empty() {
        return Err((Field::Value, "Type a value or generate one.".to_owned()));
    }
    check_secret_value(&name, &add.value).map_err(|e| (Field::Value, e.to_string()))?;
    let failed = |e: anyhow::Error| (Field::Save, format!("{e:#}"));
    if !open.projects.contains(&project) {
        vault::create_project(&open.home, &project).map_err(failed)?;
    }
    let value = Zeroizing::new(add.value.as_str().to_owned());
    open.vault
        .update(&project, "dev", |s| {
            if s.contains_key(&name) {
                bail!("{name} is already in {project}/dev");
            }
            check_case_clash(s.keys().map(String::as_str), &name, &format!("{project}/dev"))?;
            s.insert(name.clone(), value);
            Ok(())
        })
        .map_err(|e| match e.to_string() {
            m if m.contains(&name) => (Field::Name, m),
            m => (Field::Save, m),
        })?;
    add.value.clear();
    Ok((project, name))
}

fn copy_in_background(
    ctx: &egui::Context,
    home: &Path,
    project: &str,
    env: &str,
    name: String,
    done: mpsc::Sender<Copied>,
) {
    let mut args: Vec<OsString> = vec!["--project".into(), project.into(), "--env".into(), env.into()];
    if is_prod(env) {
        args.push("--allow-prod".into());
    }
    args.extend(["copy".into(), "--hold".into(), "--".into(), name.clone().into()]);
    let home = home.to_path_buf();
    let (project, env) = (project.to_owned(), env.to_owned());
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let result = std::env::current_exe()
            .map(|exe| exe.with_file_name(format!("hush{}", std::env::consts::EXE_SUFFIX)))
            .map_err(anyhow::Error::from)
            .and_then(|hush| {
                if !hush.is_file() {
                    bail!("copying needs the hush command next to hush-gui");
                }
                clip::spawn_holder(&hush, &home, &args)
            })
            .map_err(|e| format!("{e:#}"));
        let status = result.as_ref().map(|_| ()).map_err(Clone::clone);
        let _ = done.send((project, env, name, status));
        ctx.request_repaint();
        if let Ok(mut child) = result {
            let _ = child.wait();
        }
    });
}

fn move_cursor_to_end(ctx: &egui::Context, id: &str, chars: usize) {
    let id = Id::new(id);
    let mut state = TextEdit::load_state(ctx, id).unwrap_or_default();
    state
        .cursor
        .set_char_range(Some(CCursorRange::one(CCursor::new(chars))));
    state.store(ctx, id);
}

impl App {
    fn entrance(&mut self, ctx: &egui::Context) -> (Vec2, f32) {
        let (now, ppp) = ctx.input(|i| (i.time, i.pixels_per_point));
        let depth = self.view.depth();
        if depth != self.drawn_depth {
            let side = if depth > self.drawn_depth { 1.0 } else { -1.0 };
            self.entering = window::animations_enabled().then_some((now, side));
            self.drawn_depth = depth;
        }
        let Some((start, side)) = self.entering else {
            return (Vec2::ZERO, 1.0);
        };
        let left = 1.0 - (now - start + look::ENTER_FIRST_FRAME) as f32 / look::ENTER_SECONDS;
        if left <= 0.0 {
            self.entering = None;
            return (Vec2::ZERO, 1.0);
        }
        ctx.request_repaint();
        let left = left.powi(3);
        let shift = (side * look::ENTER_SLIDE * left * ppp).round() / ppp;
        (vec2(shift, 0.0), 1.0 - left)
    }

    pub fn update_ui(&mut self, ctx: &egui::Context) {
        if !std::mem::replace(&mut self.painted, true) {
            if self.preferences.size(ctx.input(|i| i.viewport().monitor_size)) != self.preferences.size(None) {
                self.preferences.resize(ctx);
            }
            if !self.shared.showing.load(Ordering::SeqCst) {
                ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            }
        }
        if self.shared.hide.swap(false, Ordering::SeqCst) {
            self.hide(ctx);
        }
        if self.shared.just_shown.swap(false, Ordering::SeqCst) && self.shared.showing.load(Ordering::SeqCst) {
            self.blanking = 0;
            self.on_show();
            if cfg!(target_os = "linux") {
                self.focus_started = Some(Instant::now());
            }
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
        while let Ok((project, env, name, result)) = self.copy_done.1.try_recv() {
            if result.is_ok()
                && let Some(open) = self.open.as_mut()
            {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs();
                open.usage.insert(vault::usage_key(&project, &env, &name), now);
                open.refresh_groups();
            }
            if let View::Project(view) = &mut self.view
                && let Err(e) = view.finish_copy(&project, &env, name, result)
            {
                self.notice = Some((e, Instant::now()));
            }
        }
        if self.shared.showing.load(Ordering::SeqCst) {
            let escape = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
            let focused = ctx.input(|i| i.viewport().focused);
            if ctx.input(|i| i.events.contains(&Event::WindowFocused(false))) {
                self.view.step_back();
            }
            if focused == Some(true) {
                self.had_focus = true;
            }
            if (escape && !self.view.step_back()) || (self.had_focus && focused == Some(false)) {
                self.hide(ctx);
            } else if let Some(started) = self.focus_started {
                if self.had_focus || started.elapsed() >= Duration::from_millis(250) {
                    self.focus_started = None;
                } else {
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                    ctx.request_repaint_after(Duration::from_millis(20));
                }
            }
        }
        if self.blanking > 0 {
            self.blanking -= 1;
            if self.blanking > 0 {
                ctx.request_repaint();
            } else if !self.shared.showing.load(Ordering::SeqCst) {
                ctx.send_viewport_cmd(if cfg!(windows) {
                    ViewportCommand::Close
                } else {
                    ViewportCommand::Visible(false)
                });
            }
            return;
        }
        if !self.shared.showing.load(Ordering::SeqCst) {
            return;
        }

        let (shift, opacity) = self.entrance(ctx);
        let mut actions = Vec::new();
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
            let full = ui.max_rect();
            let s = scale(ui);
            ui.painter().rect(
                full,
                s(26.0, 30.0),
                palette(ui).bg,
                Stroke::new(1.0_f32, Color32::from_gray(128).gamma_multiply(0.25)),
                StrokeKind::Inside,
            );
            let inner = full.shrink(s(18.0, 22.0));
            let page = inner.translate(shift);
            ui.scope_builder(UiBuilder::new().max_rect(page), |ui| {
                ui.set_clip_rect(page);
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                ui.set_opacity(opacity);
                match &mut self.view {
                    View::Display => {
                        let old = self.preferences;
                        display_view(ui, &mut self.preferences, &mut actions);
                        if old != self.preferences {
                            ctx.set_theme(self.preferences.theme());
                            if old.compact != self.preferences.compact {
                                self.preferences.resize(ctx);
                            }
                            if self.preferences.save().is_err() {
                                self.notice = Some(("Could not save display settings".into(), Instant::now()));
                            }
                        }
                    }
                    View::Home => home_view(
                        ui,
                        self.open.as_ref(),
                        self.problem.as_deref(),
                        &mut self.query,
                        &mut self.selected,
                        &mut self.focus_search,
                        &mut actions,
                    ),
                    View::Project(view) => project_view(ui, view, &mut actions),
                    View::Delete(delete) => delete_view(ui, delete, &mut actions),
                    View::Add(add) => {
                        if let Some(open) = &self.open {
                            add_view(ui, &open.projects, &open.marks, add, &mut actions);
                        }
                    }
                }
                ui.set_opacity(1.0);
                ui.set_clip_rect(inner);
                if let Some((message, at)) = &self.notice
                    && at.elapsed() < NOTICE
                {
                    notice(ui, inner, message);
                    ctx.request_repaint_after(NOTICE.saturating_sub(at.elapsed()));
                }
            });
        });
        for action in actions {
            self.apply(ctx, action);
        }
    }
}

#[cfg(not(windows))]
impl eframe::App for App {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.update_ui(ctx);
    }
}

fn notice(ui: &Ui, area: Rect, message: &str) {
    let galley = ui.painter().layout(
        message.to_owned(),
        look::ui(12.0),
        palette(ui).rose,
        area.width() - 16.0,
    );
    let pos = pos2(area.center().x - galley.size().x / 2.0, area.bottom() - galley.size().y);
    let back = Rect::from_min_size(pos, galley.size()).expand(6.0);
    ui.painter().rect_filled(back, 8.0, palette(ui).plate);
    ui.painter().galley(pos, galley, palette(ui).rose);
}

fn hover(ui: &Ui, response: &Response) -> f32 {
    let t = ui.ctx().animate_bool_with_time_and_easing(
        response.id.with("hover"),
        response.hovered(),
        look::HOVER_SECONDS,
        egui::emath::easing::cubic_out,
    );
    if response.has_focus() || response.is_pointer_button_down_on() {
        1.0
    } else {
        t
    }
}

fn full_width(ui: &mut Ui, height: f32, sense: Sense) -> (Rect, Response) {
    ui.allocate_exact_size(vec2(ui.available_width(), height), sense)
}

fn right_square(rect: Rect, size: f32, margin: f32) -> Rect {
    Rect::from_center_size(
        pos2(rect.right() - margin - size / 2.0, rect.center().y),
        Vec2::splat(size),
    )
}

fn focus_ring(ui: &Ui, response: &Response, radius: f32) {
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect,
            radius,
            Stroke::new(2.0_f32, palette(ui).blue),
            StrokeKind::Inside,
        );
    }
}

enum Button {
    Quiet,
    Raised,
    Primary,
    Accent,
    Done,
    Bin,
}

fn icon_button(ui: &Ui, rect: Rect, id: Id, icon: Icon, label: &str, kind: Button) -> Response {
    let c = palette(ui);
    let response = ui.interact(rect, id, Sense::click());
    let t = hover(ui, &response);
    let (bg, fg) = match kind {
        Button::Quiet => (
            Color32::TRANSPARENT.lerp_to_gamma(c.sub, t),
            c.dim.lerp_to_gamma(c.ink, t),
        ),
        Button::Bin => (
            Color32::TRANSPARENT.lerp_to_gamma(c.sub, t),
            c.dim.lerp_to_gamma(c.rose, t),
        ),
        Button::Raised => (c.sub.lerp_to_gamma(c.blue, t), c.ink.lerp_to_gamma(c.on, t)),
        Button::Primary => (c.ink.lerp_to_gamma(c.dim, t * 0.3), c.bg),
        Button::Accent => (c.blue.lerp_to_gamma(c.ink, t * 0.15), c.on),
        Button::Done => (c.mint, c.on),
    };
    let primary = matches!(kind, Button::Primary);
    let radius = if primary { 17.0 } else { 14.0 };
    let size = if primary {
        30.0
    } else if matches!(icon, Icon::Dice) {
        28.0
    } else {
        scale(ui)(23.0, 25.0)
    };
    let face = if response.is_pointer_button_down_on() {
        rect.shrink(1.5)
    } else {
        rect
    };
    ui.painter().rect_filled(face, radius, bg);
    look::icon(ui.painter(), icon, face.center(), size, fg);
    focus_ring(ui, &response, radius);
    named(response, label)
        .on_hover_text(label)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn delete_button(ui: &Ui, rect: Rect, id: Id, text: &str, name: &str, enabled: bool) -> bool {
    let c = palette(ui);
    let response = ui.interact(rect, id, if enabled { Sense::click() } else { Sense::hover() });
    let (bg, fg) = if enabled {
        (c.rose.lerp_to_gamma(c.ink, hover(ui, &response) * 0.15), c.on)
    } else {
        (c.sub, c.dim)
    };
    let face = if response.is_pointer_button_down_on() {
        rect.shrink(1.5)
    } else {
        rect
    };
    ui.painter().rect_filled(face, 14.0, bg);
    label(ui, face, text, look::semibold(scale(ui)(17.0, 18.0)), fg, true);
    focus_ring(ui, &response, 14.0);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, name));
    let clicked = response.clicked() && !held_or_modified_press(ui);
    if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    clicked
}

fn held_or_modified_press(ui: &Ui) -> bool {
    ui.input(|i| {
        i.events.iter().any(|event| {
            matches!(event, Event::Key { key: Key::Enter | Key::Space, pressed: true, repeat, modifiers, .. }
                if *repeat || !modifiers.is_none())
        })
    })
}

fn bin(ui: &Ui, rect: Rect, name: &str, row_hovered: bool) -> bool {
    let id = Id::new(("bin", name));
    let label = format!("Delete {name}");
    if row_hovered || ui.memory(|m| m.has_focus(id)) {
        icon_button(ui, rect, id, Icon::Bin, &label, Button::Bin).clicked()
    } else {
        named(ui.interact(rect, id, Sense::click()), &label).clicked()
    }
}

fn eye(ui: &Ui, rect: Rect, name: &str, on: bool) -> bool {
    let (icon, kind, verb) = if on {
        (Icon::Hide, Button::Raised, "Hide")
    } else {
        (Icon::Eye, Button::Quiet, "Show")
    };
    icon_button(ui, rect, Id::new(("eye", name)), icon, &format!("{verb} {name}"), kind).clicked()
}

fn label(ui: &Ui, rect: Rect, text: &str, font: egui::FontId, color: Color32, centered: bool) -> bool {
    let mut job = LayoutJob::single_section(
        text.to_owned(),
        TextFormat {
            extra_letter_spacing: -font.size * if font.size >= 28.0 { 0.045 } else { 0.02 },
            font_id: font,
            color,
            ..Default::default()
        },
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width());
    let galley = ui.painter().layout_job(job);
    let truncated = galley.elided;
    let x = if centered {
        rect.center().x - galley.size().x * 0.5
    } else {
        rect.left()
    };
    ui.painter_at(rect)
        .galley(pos2(x, rect.center().y - galley.size().y / 2.0), galley, color);
    truncated
}

fn heading(ui: &mut Ui, text: &str, form: bool) {
    let s = scale(ui);
    ui.add_space(if form { s(17.0, 22.0) } else { s(7.0, 10.0) });
    let (rect, _) = full_width(ui, s(18.0, 19.0), Sense::hover());
    ui.painter().text(
        look::at(rect, if form { 0.0 } else { 3.0 }),
        Align2::LEFT_CENTER,
        text,
        look::semibold(s(15.0, 16.0)),
        palette(ui).dim,
    );
    ui.add_space(if form { 8.0 } else { s(10.0, 12.0) });
}

fn header(ui: &mut Ui, text: &str, mark: Option<Mark>, back_to: Action, actions: &mut Vec<Action>) {
    let s = scale(ui);
    let side = s(48.0, 54.0);
    let (rect, _) = full_width(ui, side, Sense::hover());
    let back = Rect::from_min_size(rect.min, Vec2::splat(side));
    if icon_button(ui, back, Id::new("back"), Icon::Back, "Back", Button::Raised).clicked() {
        actions.push(back_to);
    }
    let mut title = rect;
    title.set_left(back.right() + 12.0);
    if let Some(mark) = mark {
        look::mark(ui, look::at(title, 15.5), 31.0, mark, palette(ui).bg);
        title.set_left(title.left() + 43.0);
        let delete = right_square(rect, 44.0, 0.0);
        title.set_right(delete.left() - 8.0);
        if icon_button(
            ui,
            delete,
            Id::new("open-delete"),
            Icon::Bin,
            "Delete project",
            Button::Bin,
        )
        .clicked()
        {
            actions.push(Action::OpenDelete);
        }
    }
    if label(ui, title, text, look::semibold(s(28.0, 32.0)), palette(ui).ink, false) {
        ui.interact(title, Id::new("title"), Sense::hover()).on_hover_text(text);
    }
}

fn segments(
    ui: &mut Ui,
    id: impl std::hash::Hash,
    choices: &[impl AsRef<str>],
    current: &str,
    opening: bool,
) -> Option<usize> {
    let c = palette(ui);
    let s = scale(ui);
    let (rect, _) = full_width(ui, s(49.0, 54.0), Sense::hover());
    ui.painter().rect_filled(rect, 16.0, c.plate);
    let mut selected = None;
    let inner = rect.shrink(4.0);
    let width = ((inner.width() + 3.0) / choices.len() as f32 - 3.0).max(86.0);
    let font = look::semibold(s(17.0, 18.0));
    let mut strip = ui.new_child(UiBuilder::new().max_rect(inner));
    strip.set_clip_rect(inner);
    let salt = (id, current, choices.len());
    if opening && let Some(index) = choices.iter().position(|choice| choice.as_ref() == current) {
        let right = (width + 3.0) * (index + 1) as f32 - 3.0;
        let mut state = egui::scroll_area::State::default();
        state.offset.x = (right - inner.width()).max(0.0);
        state.store(ui.ctx(), strip.make_persistent_id(Id::new(&salt)));
    }
    let scroll = ScrollArea::horizontal().id_salt(salt).auto_shrink(false);
    scroll.show(&mut strip, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            for (i, choice) in choices.iter().enumerate() {
                let text = choice.as_ref();
                let active = text == current;
                let (button, response) = ui.allocate_exact_size(vec2(width, inner.height()), Sense::click());
                let bg = if active {
                    c.fill
                } else {
                    c.plate.lerp_to_gamma(c.sub, hover(ui, &response))
                };
                if active {
                    ui.painter().add(
                        egui::epaint::Shadow {
                            offset: [0, 2],
                            blur: 6,
                            spread: 0,
                            color: Color32::from_black_alpha(20),
                        }
                        .as_shape(button, 12.0),
                    );
                }
                ui.painter().rect_filled(button, 12.0, bg);
                focus_ring(ui, &response, 12.0);
                let truncated = label(
                    ui,
                    button.shrink2(vec2(6.0, 0.0)),
                    text,
                    font.clone(),
                    if active { c.ink } else { c.dim },
                    true,
                );
                response.widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, true, active, text));
                if response.clicked() {
                    selected = Some(i);
                }
                if response.gained_focus() {
                    response.scroll_to_me(None);
                }
                if truncated {
                    response.on_hover_text(text);
                }
            }
        });
    });
    selected
}

fn display_view(ui: &mut Ui, preferences: &mut Preferences, actions: &mut Vec<Action>) {
    header(ui, "Display", None, Action::Home, actions);
    heading(ui, "Window size", true);
    let sizes = ["Desktop", "Compact"];
    let compact = preferences.size(ui.input(|i| i.viewport().monitor_size)).x == 400.0;
    if let Some(index) = segments(ui, "sizes", &sizes, sizes[usize::from(compact)], false) {
        preferences.compact = Some(index == 1);
    }
    heading(ui, "Theme", true);
    let themes = ["Dark", "Light"];
    if let Some(index) = segments(ui, "themes", &themes, themes[usize::from(preferences.light)], false) {
        preferences.light = index == 1;
    }
}

fn text_field(
    ui: &mut Ui,
    rect: Rect,
    id: &str,
    text: &mut dyn egui::TextBuffer,
    hint: &str,
    font: egui::FontId,
    password: bool,
) -> egui::text_edit::TextEditOutput {
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    TextEdit::singleline(text)
        .id(Id::new(id))
        .frame(false)
        .font(font)
        .text_color(palette(ui).ink)
        .hint_text(RichText::new(hint).color(palette(ui).dim))
        .desired_width(rect.width())
        .min_size(rect.size())
        .vertical_align(Align::Center)
        .margin(Margin::ZERO)
        .password(password)
        .show(&mut child)
}

fn ghost(ui: &Ui, output: &egui::text_edit::TextEditOutput, rest: &str, font: egui::FontId) {
    let pos = output.galley_pos + vec2(output.galley.rect.width() + 2.0, 0.0);
    ui.painter().with_clip_rect(output.text_clip_rect).text(
        pos,
        Align2::LEFT_TOP,
        rest,
        font,
        palette(ui).dim.gamma_multiply(0.7),
    );
}

struct SearchBar {
    hits: Vec<Hit>,
    enter: bool,
    moved: bool,
}

fn search_bar(
    ui: &mut Ui,
    projects: &[String],
    secrets: &[(String, String)],
    query: &mut String,
    selected: &mut usize,
    focus_search: &mut bool,
    actions: &mut Vec<Action>,
) -> SearchBar {
    let entry = query.clone();
    let searching = *focus_search || ui.memory(|m| m.focused().is_none_or(|id| id == Id::new(SEARCH)));
    if searching && ui.input(|i| i.key_pressed(Key::Tab)) {
        let top = search::search(query, projects, secrets)
            .into_iter()
            .next()
            .filter(|hit| search::completion(query, hit.name()).is_some());
        if let Some(hit) = top
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Tab))
        {
            *query = hit.name().to_owned();
            move_cursor_to_end(ui.ctx(), SEARCH, query.chars().count());
            ui.memory_mut(|m| m.move_focus(FocusDirection::None));
        }
    }
    let (enter, up, down) = ui.input_mut(|i| {
        (
            searching && i.consume_key(Modifiers::NONE, Key::Enter),
            searching && i.consume_key(Modifiers::NONE, Key::ArrowUp),
            searching && i.consume_key(Modifiers::NONE, Key::ArrowDown),
        )
    });

    if up || down {
        ui.memory_mut(|m| m.move_focus(FocusDirection::None));
    }
    let s = scale(ui);
    let colors = palette(ui);
    let side = s(56.0, 64.0);
    let (bar, _) = full_width(ui, side, Sense::hover());
    let plus = right_square(bar, side, 0.0);
    let field = Rect::from_min_max(bar.min, pos2(plus.left() - 10.0, bar.bottom()));
    let backing = ui.painter().add(Shape::Noop);
    let search = Rect::from_min_size(field.min, vec2(49.0, side));
    look::icon(ui.painter(), Icon::Search, look::at(field, 26.5), 23.0, colors.dim);
    let more = right_square(field, 44.0, 4.0);
    let text_rect = Rect::from_min_max(pos2(search.right(), field.top()), pos2(more.left(), field.bottom()));
    let font = look::ui(s(21.0, 23.0));
    if *focus_search
        || ui
            .interact(
                search,
                Id::new("focus-search"),
                Sense::click() - Sense::focusable_noninteractive(),
            )
            .clicked()
    {
        ui.memory_mut(|m| m.request_focus(Id::new(SEARCH)));
        *focus_search = false;
    }
    let output = text_field(ui, text_rect, SEARCH, query, "Search", font.clone(), false);
    ui.painter()
        .set(backing, look::field(ui, field, output.response.has_focus()));
    if icon_button(
        ui,
        more,
        Id::new("display"),
        Icon::More,
        "Display settings",
        Button::Quiet,
    )
    .clicked()
    {
        actions.push(Action::Display);
    }
    if *query != entry {
        *selected = 0;
    }
    let hits = search::search(query, projects, secrets);
    if let Some(rest) = hits.first().and_then(|hit| search::completion(query, hit.name())) {
        ghost(ui, &output, rest, font);
    }
    if down && *selected + 1 < hits.len() {
        *selected += 1;
    }
    if up {
        *selected = selected.saturating_sub(1);
    }
    *selected = (*selected).min(hits.len().saturating_sub(1));

    if icon_button(ui, plus, Id::new("plus"), Icon::Plus, "Add a secret", Button::Primary).clicked() {
        actions.push(Action::OpenAdd);
    }
    SearchBar {
        hits,
        enter,
        moved: up || down || *query != entry,
    }
}

fn home_view(
    ui: &mut Ui,
    open: Option<&Open>,
    problem: Option<&str>,
    query: &mut String,
    selected: &mut usize,
    focus_search: &mut bool,
    actions: &mut Vec<Action>,
) {
    let (projects, secrets) = open.map_or((&[][..], &[][..]), |o| (o.projects.as_slice(), o.secrets.as_slice()));
    let SearchBar { hits, enter, moved } = search_bar(ui, projects, secrets, query, selected, focus_search, actions);

    if let Some(problem) = problem {
        ui.add_space(16.0);
        ui.label(RichText::new(problem).color(palette(ui).dim).font(look::ui(13.0)));
        return;
    }
    let Some(open) = open else {
        return;
    };
    let open_hit = |hit: &Hit| {
        let (project, name, env) = destination(hit, &open.secret_env, &open.envs);
        Action::OpenProject {
            project: project.to_owned(),
            env: Some(env.to_owned()),
            highlight: name.map(str::to_owned),
        }
    };
    if enter && let Some(hit) = hits.get(*selected) {
        actions.push(open_hit(hit));
    }
    ui.add_space(LIST_GAP);
    if query.is_empty() {
        ScrollArea::vertical()
            .id_salt("projects")
            .auto_shrink(false)
            .show(ui, |ui| {
                if let Some(project) = projects_view(ui, projects, &open.recent, &open.earlier, &open.marks) {
                    actions.push(Action::OpenProject {
                        project,
                        env: None,
                        highlight: None,
                    });
                }
            });
        return;
    }
    if hits.is_empty() {
        empty(ui, "No matches");
        return;
    }
    ScrollArea::vertical()
        .id_salt("search-results")
        .auto_shrink(false)
        .show_rows(ui, scale(ui)(68.0, 75.0), hits.len(), |ui, range| {
            for i in range.clone() {
                let (project, name, env) = destination(&hits[i], &open.secret_env, &open.envs);
                let detail = if name.is_some() {
                    Detail::Secret { project, env }
                } else {
                    Detail::Subtitle(env)
                };
                let response = project_row(
                    ui,
                    open.marks[project],
                    name.unwrap_or(project),
                    Some(detail),
                    i == *selected,
                    false,
                );
                if response.clicked() {
                    actions.push(open_hit(&hits[i]));
                }
            }
            if moved {
                let height = scale(ui)(68.0, 75.0);
                let pos = pos2(
                    ui.max_rect().left(),
                    ui.max_rect().top() + height * (*selected as f32 - range.start as f32),
                );
                ui.scroll_to_rect(Rect::from_min_size(pos, vec2(ui.available_width(), height)), None);
            }
        });
}

fn destination<'a>(
    hit: &'a Hit,
    secret_env: &'a BTreeMap<(String, String), String>,
    envs: &'a BTreeMap<String, Vec<String>>,
) -> (&'a str, Option<&'a str>, &'a str) {
    let (project, name) = match hit {
        Hit::Project(project) => (project, None),
        Hit::Secret { project, name } => (project, Some(name)),
    };
    let env = name
        .and_then(|name| secret_env.get(&(project.clone(), name.clone())))
        .map_or_else(|| default_env(envs, project), String::as_str);
    (project, name.map(String::as_str), env)
}

fn default_env<'a>(envs: &'a BTreeMap<String, Vec<String>>, project: &str) -> &'a str {
    let options = envs.get(project).map(Vec::as_slice).unwrap_or_default();
    if options.is_empty() || options.iter().any(|e| e == "dev") {
        "dev"
    } else {
        &options[0]
    }
}

fn empty(ui: &mut Ui, message: &str) {
    ui.add_space(30.0);
    ui.label(RichText::new(message).font(look::ui(18.0)).color(palette(ui).dim));
}

fn divider(ui: &Ui, rect: Rect) {
    ui.painter().line_segment(
        [rect.left_top(), rect.right_top()],
        Stroke::new(1.0_f32, palette(ui).rule),
    );
}

fn row_fill(ui: &Ui, rect: Rect, selected: bool, hover: f32) -> Color32 {
    let c = palette(ui);
    let bg = if selected {
        c.active
    } else {
        c.bg.lerp_to_gamma(c.sub, hover)
    };
    let edge = if selected {
        Stroke::new(1.0_f32, c.blue)
    } else {
        Stroke::NONE
    };
    ui.painter().rect(rect, 15.0, bg, edge, StrokeKind::Inside);
    bg
}

fn projects_view(
    ui: &mut Ui,
    projects: &[String],
    recent: &[String],
    earlier: &[String],
    marks: &BTreeMap<String, Mark>,
) -> Option<String> {
    let c = palette(ui);
    let s = scale(ui);
    if projects.is_empty() {
        empty(ui, "Use + to add your first secret");
        return None;
    }
    let mut chosen = None;
    if !recent.is_empty() {
        heading(ui, "Recent", false);
        let gap = s(10.0, 12.0);
        let width = (ui.available_width() - 2.0 * gap) / 3.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for project in recent {
                let (tile, response) = ui.allocate_exact_size(vec2(width, s(111.0, 133.0)), Sense::click());
                let bg = c.plate.lerp_to_gamma(c.sub, hover(ui, &response));
                let radius = s(20.0, 23.0);
                ui.painter().rect(
                    tile,
                    radius,
                    bg,
                    Stroke::new(1.0_f32, Color32::from_gray(128).gamma_multiply(0.11)),
                    StrokeKind::Inside,
                );
                focus_ring(ui, &response, radius);
                let center = tile.center() - vec2(0.0, s(17.0, 19.0));
                look::mark(ui, center, s(45.0, 52.0), marks[project.as_str()], bg);
                let text = Rect::from_center_size(tile.center() + vec2(0.0, s(28.5, 33.0)), vec2(width - 8.0, 32.0));
                let clipped = label(ui, text, project, look::semibold(s(18.0, 20.0)), c.ink, true);
                let response = named(response, project);
                if response.clicked() {
                    chosen = Some(project.clone());
                }
                if clipped {
                    response.on_hover_text(project.as_str());
                }
            }
        });
    }
    if !earlier.is_empty() {
        if !recent.is_empty() {
            ui.add_space(LIST_GAP);
        }
        heading(ui, if recent.is_empty() { "Projects" } else { "Earlier" }, false);
        for (i, project) in earlier.iter().enumerate() {
            if project_row(ui, marks[project.as_str()], project, None, false, i > 0).clicked() {
                chosen = Some(project.clone());
            }
        }
    }
    chosen
}

enum Detail<'a> {
    Secret { project: &'a str, env: &'a str },
    Subtitle(&'a str),
}

fn project_row(
    ui: &mut Ui,
    mark: Mark,
    name: &str,
    detail: Option<Detail<'_>>,
    selected: bool,
    rule: bool,
) -> Response {
    let c = palette(ui);
    let s = scale(ui);
    let height = if detail.is_some() { s(68.0, 75.0) } else { s(54.0, 64.0) };
    let (row, response) = full_width(ui, height, Sense::click());
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    if !ui.is_rect_visible(row) {
        return response;
    }
    let bg = row_fill(ui, row, selected, hover(ui, &response));
    if rule {
        divider(ui, row);
    }
    focus_ring(ui, &response, 15.0);
    let side = s(28.0, 32.0);
    let icon = look::at(row, if detail.is_some() { 10.0 } else { 8.0 } + side / 2.0);
    look::mark(ui, icon, side, mark, bg);
    look::icon(
        ui.painter(),
        Icon::Next,
        pos2(row.right() - 18.0, row.center().y),
        19.0,
        c.dim,
    );
    let mut text = row;
    text.set_left(icon.x + side / 2.0 + 14.0);
    text.set_right(row.right() - 36.0);
    let mut font = look::semibold(s(19.0, 21.0));
    let mut title = name.to_owned();
    let mut clipped = false;
    if let Some(info) = detail {
        text.set_bottom(row.center().y + 1.0);
        let meta = Rect::from_min_max(
            pos2(text.left(), row.center().y + 3.0),
            pos2(text.right(), row.center().y + 25.0),
        );
        text.set_top(row.center().y - 24.0);
        match info {
            Detail::Subtitle(subtitle) => {
                clipped = label(ui, meta, subtitle, look::ui(14.0), c.dim, false);
                title = format!("{name} · {subtitle}");
            }
            Detail::Secret { project, env } => {
                font = look::key(s(16.0, 18.0));
                title = format!("{name} · {project} · {env}");
                let detail = format!("{project} · {env}");
                let meta_font = look::ui(14.0);
                let width = |text: &str| {
                    ui.painter()
                        .layout_no_wrap(text.to_owned(), meta_font.clone(), c.dim)
                        .size()
                        .x
                };
                if width(&detail) <= meta.width() {
                    label(ui, meta, &detail, meta_font, c.dim, false);
                } else {
                    let suffix = format!(" · {env}");
                    let split = meta.right() - width(&suffix).min(meta.width() * 0.55);
                    let project_rect = Rect::from_min_max(meta.min, pos2(split, meta.bottom()));
                    let env_rect = Rect::from_min_max(pos2(split, meta.top()), meta.max);
                    label(ui, project_rect, project, meta_font.clone(), c.dim, false);
                    label(ui, env_rect, &suffix, meta_font, c.dim, false);
                    clipped = true;
                }
            }
        }
    }
    clipped |= label(ui, text, name, font, c.ink, false);
    let response = named(response, &title);
    if clipped {
        response.on_hover_text(title)
    } else {
        response
    }
}

fn project_view(ui: &mut Ui, view: &mut ProjectView, actions: &mut Vec<Action>) {
    let c = palette(ui);
    let s = scale(ui);
    header(ui, &view.project, Some(view.mark), Action::Home, actions);
    ui.add_space(s(16.0, 20.0));
    let opening = std::mem::take(&mut view.opening);
    if let Some(i) = segments(ui, ("environments", &view.project), &view.envs, &view.env, opening)
        && view.envs[i] != view.env
    {
        actions.push(Action::Env(view.envs[i].clone()));
    }
    ui.add_space(s(11.0, 14.0));
    if view.names.is_empty() {
        empty(ui, "No secrets yet");
        return;
    }
    let mut repaint_in: Option<Duration> = None;
    let mut asked = None;
    let padding = s(7.0, 10.0);
    let gap = s(5.0, 8.0);
    let side = s(48.0, 54.0);
    let text_width = ui.available_width() - 2.0 * padding - 3.0 * gap - 2.0 * 44.0 - side;
    ScrollArea::vertical()
        .id_salt(("keys", &view.project, &view.env))
        .auto_shrink(false)
        .show(ui, |ui| {
            let mut previous_selected = false;
            for (i, name) in view.names.iter().enumerate() {
                let selected = view.highlight.as_ref() == Some(name);
                let revealed = view.revealed.get(name);
                let mut job = LayoutJob::simple(name.clone(), look::key(s(16.0, 18.0)), c.ink, text_width);
                job.wrap.break_anywhere = true;
                let key = ui.painter().layout_job(job);
                let question = view.awaits(name).then(|| {
                    let text = format!("Delete from {}? No undo.", view.env);
                    ui.painter().layout(text, look::ui(14.0), c.rose, text_width)
                });
                let text_height = key.size().y + question.as_ref().map_or(0.0, |q| q.size().y + 4.0);
                let key_height = s(73.0, 86.0).max(text_height + 18.0);
                let value = revealed.map(|value| {
                    ui.painter().layout(
                        value.to_string(),
                        look::mono(14.0),
                        c.dim,
                        ui.available_width() - 2.0 * padding,
                    )
                });
                let height = key_height + value.as_ref().map_or(0.0, |v| v.size().y + 9.0);
                let (row, _) = full_width(ui, height, Sense::hover());
                let key_row = Rect::from_min_size(row.min, vec2(row.width(), key_height));
                if selected && opening {
                    ui.scroll_to_rect(key_row, Some(Align::Center));
                }
                if question.is_some() {
                    ui.painter().rect_filled(row, 15.0, c.bg.lerp_to_gamma(c.rose, 0.12));
                } else if selected {
                    row_fill(ui, row, true, 0.0);
                } else if i > 0 && !previous_selected {
                    divider(ui, row);
                }
                previous_selected = selected || question.is_some();
                let copy = right_square(key_row, side, padding);
                let show = right_square(key_row, 44.0, padding + side + gap);
                let remove = right_square(key_row, 44.0, padding + side + 2.0 * gap + 44.0);
                let pos = pos2(row.left() + padding, key_row.center().y - text_height / 2.0);
                let clip = ui.painter_at(row);
                let below = pos + vec2(0.0, key.size().y + 4.0);
                clip.galley(pos, key, c.ink);
                if let Some(value) = value {
                    clip.galley(pos2(pos.x, key_row.bottom()), value, c.dim);
                }
                if let Some(question) = question {
                    clip.galley(below, question, c.rose);
                    let cancel = Id::new(("bin", name));
                    if icon_button(ui, remove, cancel, Icon::Close, "Cancel", Button::Quiet).clicked() {
                        actions.push(Action::Back);
                    }
                    let confirm = Rect::from_min_max(pos2(show.left(), copy.top()), copy.max);
                    let label = format!("Delete {name} from {}", view.env);
                    if delete_button(ui, confirm, Id::new(("delete", name)), "Delete", &label, true) {
                        actions.push(Action::DeleteSecret(name.clone()));
                    }
                    continue;
                }
                if bin(ui, remove, name, ui.rect_contains_pointer(row)) {
                    asked = Some(name.clone());
                }
                if eye(ui, show, name, revealed.is_some()) {
                    actions.push(Action::Reveal(name.clone()));
                }
                let (icon, kind, verb) =
                    if let Some(elapsed) = view.copied.get(name).map(Instant::elapsed).filter(|e| *e < TICK) {
                        let left = TICK - elapsed;
                        repaint_in = Some(repaint_in.map_or(left, |r| r.min(left)));
                        (Icon::Check, Button::Done, "Copied")
                    } else {
                        (
                            Icon::Copy,
                            if selected { Button::Accent } else { Button::Raised },
                            "Copy",
                        )
                    };
                if icon_button(
                    ui,
                    copy,
                    Id::new(("copy", name)),
                    icon,
                    &format!("{verb} {name} · Clipboard clears in 30 s"),
                    kind,
                )
                .clicked()
                {
                    actions.push(Action::Copy(name.clone()));
                }
            }
        });
    if asked.is_some() {
        view.deleting = asked;
        ui.ctx().request_repaint();
    }
    if let Some(after) = repaint_in {
        ui.ctx().request_repaint_after(after);
    }
}

fn delete_view(ui: &mut Ui, delete: &mut DeleteView, actions: &mut Vec<Action>) {
    let c = palette(ui);
    let s = scale(ui);
    let project = &delete.view.project;
    header(ui, &format!("Delete {project}"), None, Action::Back, actions);
    heading(ui, "This removes", true);
    let prompt = ui.painter().layout(
        format!("Type {project} to confirm"),
        look::semibold(s(15.0, 16.0)),
        c.dim,
        ui.available_width(),
    );
    let (field_height, button_height, space) = (s(58.0, 68.0), s(56.0, 66.0), s(14.0, 20.0));
    let below = 2.0 * space + prompt.size().y + 8.0 + field_height + button_height;
    ScrollArea::vertical()
        .id_salt("delete-counts")
        .auto_shrink([false, true])
        .max_height(ui.available_height() - below)
        .show(ui, |ui| {
            if delete.counts.is_empty() {
                let (row, _) = full_width(ui, s(38.0, 44.0), Sense::hover());
                label(ui, row, "No secrets", look::ui(18.0), c.ink, false);
            }
            for (i, (env, count)) in delete.counts.iter().enumerate() {
                let (row, _) = full_width(ui, s(38.0, 44.0), Sense::hover());
                if i > 0 {
                    divider(ui, row);
                }
                let count = match count {
                    Some(1) => "1 secret".to_owned(),
                    Some(n) => format!("{n} secrets"),
                    None => "unreadable".to_owned(),
                };
                let count = ui
                    .painter()
                    .text(row.right_center(), Align2::RIGHT_CENTER, count, look::ui(18.0), c.dim);
                let mut name = row;
                name.set_right(count.left() - 12.0);
                label(ui, name, env, look::ui(18.0), c.ink, false);
            }
        });
    ui.add_space(space);
    let (rect, _) = full_width(ui, prompt.size().y, Sense::hover());
    ui.painter().galley(rect.min, prompt, c.dim);
    ui.add_space(8.0);
    let (field, _) = full_width(ui, field_height, Sense::hover());
    let backing = ui.painter().add(Shape::Noop);
    let enter = ui.input(|i| i.key_pressed(Key::Enter));
    let submitted = enter && ui.memory(|m| m.has_focus(Id::new(DELETE_NAME))) && !held_or_modified_press(ui);
    let output = text_field(
        ui,
        field.shrink2(vec2(15.0, 0.0)),
        DELETE_NAME,
        &mut delete.typed,
        "Project name",
        look::ui(s(18.0, 20.0)),
        false,
    );
    if std::mem::take(&mut delete.focus) {
        output.response.request_focus();
    }
    ui.painter()
        .set(backing, look::field(ui, field, output.response.has_focus()));
    let matches = delete.typed == *project;
    ui.add_space((ui.available_height() - button_height).max(4.0));
    let (button, _) = full_width(ui, button_height, Sense::hover());
    let label = format!("Delete project {project}");
    let clicked = delete_button(ui, button, Id::new("delete-project"), "Delete project", &label, matches);
    if matches && (clicked || submitted) {
        actions.push(Action::DeleteProject);
    } else if enter && output.response.lost_focus() {
        output.response.request_focus();
    }
}

fn project_matches(projects: &[String], typed: &str) -> Vec<String> {
    if typed.is_empty() {
        return projects.to_vec();
    }
    search::search(typed, projects, &[])
        .into_iter()
        .map(|h| h.name().to_owned())
        .collect()
}

fn add_view(
    ui: &mut Ui,
    projects: &[String],
    marks: &BTreeMap<String, Mark>,
    add: &mut AddView,
    actions: &mut Vec<Action>,
) {
    let c = palette(ui);
    let s = scale(ui);
    let height = s(58.0, 68.0);
    header(ui, "Add secret", None, Action::Home, actions);
    heading(ui, "Project · dev", true);
    let (project, _) = full_width(ui, height, Sense::hover());
    project_field(ui, project, projects, marks, add);
    if add.picking {
        return;
    }

    let enter = ui.input(|i| i.key_pressed(Key::Enter));
    heading(ui, "Name", true);
    let (name, _) = full_width(ui, height, Sense::hover());
    let backing = ui.painter().add(Shape::Noop);
    let output = text_field(
        ui,
        name.shrink2(vec2(15.0, 0.0)),
        ADD_NAME,
        &mut add.name,
        "Name",
        look::key(s(16.0, 18.0)),
        false,
    );
    if add.focus == Some(Field::Name) {
        output.response.request_focus();
        add.focus = None;
    }
    ui.painter()
        .set(backing, look::field(ui, name, output.response.has_focus()));
    if output.response.lost_focus() && enter {
        add.focus = Some(Field::Value);
    }

    heading(ui, "Value", true);
    let (value, _) = full_width(ui, height, Sense::hover());
    let backing = ui.painter().add(Shape::Noop);
    let dice = right_square(value, s(46.0, 54.0), s(6.0, 7.0));
    let show = right_square(value, 44.0, dice.width() + 12.0);
    let mut text = value.shrink2(vec2(15.0, 0.0));
    text.set_right(show.left() - 4.0);
    if ui.memory(|m| m.has_focus(Id::new(ADD_VALUE))) {
        ui.input_mut(|i| i.events.retain(|e| !matches!(e, Event::Copy | Event::Cut)));
    }
    let output = text_field(
        ui,
        text,
        ADD_VALUE,
        &mut *add.value,
        "Value",
        look::mono(s(16.0, 18.0)),
        !add.reveal,
    );
    if add.focus == Some(Field::Value) {
        output.response.request_focus();
        add.focus = None;
    }
    ui.painter()
        .set(backing, look::field(ui, value, output.response.has_focus()));
    if eye(ui, show, "value", add.reveal) {
        add.reveal = !add.reveal;
    }
    if icon_button(
        ui,
        dice,
        Id::new("add-dice"),
        Icon::Dice,
        "Generate a value",
        Button::Accent,
    )
    .clicked()
    {
        actions.push(Action::Generate);
    }
    let submit = output.response.lost_focus() && enter;
    let save_height = s(56.0, 66.0);
    ui.add_space((ui.available_height() - save_height).max(4.0));
    let (save, _) = full_width(ui, save_height, Sense::hover());
    if icon_button(ui, save, Id::new("save"), Icon::Plus, "Save to dev", Button::Primary).clicked() || submit {
        actions.push(Action::Save);
    }
    if let Some((field, message, at)) = &add.error
        && at.elapsed() < NOTICE
    {
        let target = match field {
            Field::Project => project,
            Field::Name => name,
            Field::Value => value,
            Field::Save => save,
        };
        ui.painter()
            .rect_stroke(target, 16.0, Stroke::new(1.5_f32, c.rose), StrokeKind::Inside);
        let mut area = ui.max_rect();
        area.set_bottom(save.top() - 8.0);
        notice(ui, area, message);
        ui.ctx().request_repaint_after(NOTICE.saturating_sub(at.elapsed()));
    }
}

fn project_field(ui: &mut Ui, rect: Rect, projects: &[String], marks: &BTreeMap<String, Mark>, add: &mut AddView) {
    let c = palette(ui);
    let id = Id::new(ADD_PROJECT);
    let backing = ui.painter().add(Shape::Noop);
    let arrow = right_square(rect, 44.0, 6.0);
    let mut input = rect;
    input.set_left(rect.left() + 53.0);
    input.set_right(arrow.left() - 4.0);
    if add.focus == Some(Field::Project) {
        ui.memory_mut(|m| m.request_focus(id));
        add.focus = None;
    }
    let focused = ui.memory(|m| m.has_focus(id));
    let (up, down, enter, tab) = ui.input_mut(|i| {
        (
            focused && i.consume_key(Modifiers::NONE, Key::ArrowUp),
            focused && i.consume_key(Modifiers::NONE, Key::ArrowDown),
            focused && i.consume_key(Modifiers::NONE, Key::Enter),
            focused && i.key_pressed(Key::Tab) && i.modifiers.is_none(),
        )
    });
    if up || down {
        ui.memory_mut(|m| m.move_focus(FocusDirection::None));
    }
    if tab
        && let Some(top) = project_matches(projects, &add.project).first()
        && search::completion(&add.project, top).is_some()
    {
        ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Tab));
        ui.memory_mut(|m| m.move_focus(FocusDirection::None));
        add.project.clone_from(top);
        move_cursor_to_end(ui.ctx(), ADD_PROJECT, add.project.chars().count());
    }
    let font = look::ui(18.0);
    let output = text_field(
        ui,
        input,
        ADD_PROJECT,
        &mut add.project,
        "Search or create",
        font.clone(),
        false,
    );
    ui.painter()
        .set(backing, look::field(ui, rect, output.response.has_focus()));
    let typed = add.project.trim();
    let existing = marks.get(typed);
    let symbol = look::at(rect, 27.0);
    if let Some(&mark) = existing {
        look::mark(ui, symbol, 28.0, mark, c.plate);
    } else if typed.is_empty() {
        look::icon(ui.painter(), Icon::Search, symbol, 22.0, c.dim);
    } else {
        look::icon(ui.painter(), Icon::Plus, symbol, 24.0, c.blue);
    }
    let toggle = icon_button(
        ui,
        arrow,
        Id::new("pick-project"),
        Icon::Down,
        "Choose project",
        Button::Quiet,
    );
    let was_picking = add.picking;
    if toggle.clicked() {
        add.picking = !add.picking;
        if add.picking {
            output.response.request_focus();
        }
        add.selected = 0;
    }
    if output.response.changed() || output.response.clicked() || up || down {
        add.picking = true;
        if output.response.changed() {
            add.selected = 0;
        }
    }
    if tab {
        add.picking = false;
    }
    if !add.picking {
        if enter {
            add.focus = Some(Field::Name);
        }
        return;
    }
    let mut matches = if existing.is_some() {
        projects.to_vec()
    } else {
        project_matches(projects, typed)
    };
    if existing.is_none()
        && output.response.has_focus()
        && let Some(rest) = matches.first().and_then(|top| search::completion(&add.project, top))
    {
        ghost(ui, &output, rest, font);
    }
    let new = !typed.is_empty() && existing.is_none();
    if new {
        matches.insert(0, typed.to_owned());
    } else if existing.is_some() && (toggle.clicked() || output.response.clicked() || output.response.changed()) {
        add.selected = projects.iter().position(|p| p == typed).unwrap_or_default();
    }
    if down && (!typed.is_empty() || was_picking) {
        add.selected += 1;
    }
    if up {
        add.selected = add.selected.saturating_sub(1);
    }
    add.selected = add.selected.min(matches.len().saturating_sub(1));
    let mut choice = None;
    ui.add_space(10.0);
    if matches.is_empty() {
        empty(ui, "Type a new project name");
    }
    let mut list = ui.new_child(UiBuilder::new().max_rect(ui.available_rect_before_wrap()));
    ScrollArea::vertical()
        .id_salt("chooser")
        .auto_shrink(false)
        .show(&mut list, |ui| {
            for (i, name) in matches.iter().enumerate() {
                let mark = marks.get(name).copied().unwrap_or_else(|| Mark::for_name(name));
                let detail = (i == 0 && new).then_some(Detail::Subtitle("New project"));
                let response = project_row(ui, mark, name, detail, i == add.selected, false);
                if i == add.selected
                    && (up || down || output.response.changed() || toggle.clicked() || output.response.clicked())
                {
                    response.scroll_to_me(None);
                }
                if response.clicked() || (enter && i == add.selected) {
                    choice = Some(name.clone());
                }
            }
        });
    if let Some(project) = choice {
        ui.ctx().request_discard("Project chosen");
        add.project = project;
        move_cursor_to_end(ui.ctx(), ADD_PROJECT, add.project.chars().count());
        add.picking = false;
        add.selected = 0;
        add.focus = Some(Field::Name);
        ui.ctx().request_repaint();
    }
}

fn named(response: Response, label: &str) -> Response {
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo_view() -> ProjectView {
        ProjectView {
            mark: Mark::for_name("demo"),
            project: "demo".to_owned(),
            envs: vec!["dev".to_owned()],
            env: "dev".to_owned(),
            names: vec!["TOKEN".to_owned()],
            revealed: BTreeMap::from([("TOKEN".to_owned(), Zeroizing::new("Xk3v9QpL2mRt7wZa".to_owned()))]),
            highlight: None,
            opening: true,
            copied: BTreeMap::new(),
            deleting: None,
        }
    }

    #[test]
    fn copy_markers_belong_to_the_original_project_and_environment() {
        let mut view = demo_view();
        view.finish_copy("demo", "dev", "TOKEN".into(), Ok(())).unwrap();
        assert!(view.copied.contains_key("TOKEN"));
        view.switch_env("staging".into(), vec!["TOKEN".into()]);
        assert!(view.copied.is_empty());
        view.finish_copy("demo", "dev", "TOKEN".into(), Ok(())).unwrap();
        view.finish_copy("other", "staging", "TOKEN".into(), Ok(())).unwrap();
        assert!(view.copied.is_empty());
    }

    #[test]
    fn late_copy_errors_are_only_reported_in_the_original_view() {
        let mut view = demo_view();
        let mut failed = |project, env| view.finish_copy(project, env, "TOKEN".into(), Err("busy".into()));
        assert!(failed("other", "dev").is_ok());
        assert!(failed("demo", "staging").is_ok());
        assert_eq!(failed("demo", "dev").unwrap_err(), "busy");
        assert!(view.copied.is_empty());
    }

    fn add_frame(ctx: &egui::Context, add: &mut AddView, events: Vec<Event>, compact: bool) -> Vec<Action> {
        let projects = ["alpha", "orbit", "orbit-watch"].map(String::from);
        let marks = monogram::assign(&projects);
        let prefs = Preferences {
            compact: Some(compact),
            light: compact,
        };
        ctx.set_theme(prefs.theme());
        let size = prefs.size(None);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            ..Default::default()
        };
        let mut actions = Vec::new();
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                let inner = ui.max_rect().shrink(scale(ui)(18.0, 22.0));
                ui.scope_builder(UiBuilder::new().max_rect(inner), |ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    add_view(ui, &projects, &marks, add, &mut actions);
                    if !add.picking {
                        let save = ctx.read_response(Id::new("save")).unwrap().rect;
                        assert_eq!(save.bottom(), inner.bottom());
                        assert_eq!(save.width(), inner.width());
                        assert!(save.height() >= 56.0);
                    }
                });
            });
        });
        actions
    }

    #[test]
    fn exact_project_stays_selected_between_typing_and_enter() {
        let ctx = egui::Context::default();
        look::install_fonts(&ctx);
        let mut add = AddView::new();
        add_frame(&ctx, &mut add, vec![Event::Text("orbit".into())], true);
        add_frame(&ctx, &mut add, vec![], true);
        add_frame(&ctx, &mut add, vec![key(Key::Enter)], true);
        assert_eq!(add.project, "orbit");
        assert!(!add.picking);
        assert!(ctx.memory(|m| m.has_focus(Id::new(ADD_NAME))));
    }

    #[test]
    fn chooser_accepts_new_names_and_keyboard_selection() {
        for (compact, choose_existing) in [(true, false), (false, true)] {
            let ctx = egui::Context::default();
            look::install_fonts(&ctx);
            let mut add = AddView::new();
            add_frame(&ctx, &mut add, vec![Event::Text("or".into())], compact);
            assert!(add.picking);
            if choose_existing {
                add_frame(&ctx, &mut add, vec![key(Key::ArrowDown)], compact);
                assert_eq!(add.selected, 1);
                assert!(ctx.memory(|m| m.has_focus(Id::new(ADD_PROJECT))));
            }
            add_frame(&ctx, &mut add, vec![key(Key::Enter)], compact);
            assert_eq!(add.project, if choose_existing { "orbit" } else { "or" });
            add_frame(
                &ctx,
                &mut add,
                vec![Event::Text("TOKEN".into()), key(Key::Enter)],
                compact,
            );
            assert_eq!(add.name, "TOKEN");
            let actions = add_frame(&ctx, &mut add, vec![key(Key::Enter)], compact);
            assert!(matches!(actions.as_slice(), [Action::Save]));
        }
    }

    #[test]
    fn search_destination_follows_the_environment_holding_the_key() {
        let envs = BTreeMap::from([("alpha".to_owned(), vec!["beta".to_owned(), "dev".to_owned()])]);
        let secret_env = BTreeMap::from([(("alpha".to_owned(), "TOKEN".to_owned()), "beta".to_owned())]);
        let hit = Hit::Secret {
            project: "alpha".into(),
            name: "TOKEN".into(),
        };
        assert_eq!(destination(&hit, &secret_env, &envs), ("alpha", Some("TOKEN"), "beta"));
        assert_eq!(
            destination(&Hit::Project("alpha".into()), &secret_env, &envs),
            ("alpha", None, "dev")
        );
    }

    #[test]
    fn compact_results_keep_the_environment_visible_for_long_names() {
        let ctx = egui::Context::default();
        look::install_fonts(&ctx);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 460.0))),
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut choices = (0..10).map(|i| format!("test-{i}")).collect::<Vec<_>>();
                choices.push("staging".into());
                segments(ui, "environments", &choices, "staging", true);
                project_row(
                    ui,
                    Mark::for_name("alpha"),
                    &"A".repeat(256),
                    Some(Detail::Secret {
                        project: &"a".repeat(64),
                        env: "staging",
                    }),
                    true,
                    false,
                );
            });
        });
        let visible = output
            .shapes
            .iter()
            .filter_map(|s| {
                if let Shape::Text(text) = &s.shape
                    && s.clip_rect.contains_rect(text.visual_bounding_rect())
                {
                    return Some(text.galley.text());
                }
                None
            })
            .collect::<Vec<_>>();
        assert!(visible.contains(&"staging"));
        assert!(visible.contains(&" · staging"));
    }

    fn project_frame(ctx: &egui::Context, view: &mut ProjectView, events: Vec<Event>) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 460.0))),
            events,
            ..Default::default()
        };
        ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| project_view(ui, view, &mut Vec::new()));
        })
    }

    fn frame(ctx: &egui::Context, events: Vec<Event>, mut draw: impl FnMut(&mut Ui, &mut Vec<Action>)) -> Vec<Action> {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 460.0))),
            events,
            ..Default::default()
        };
        let mut actions = Vec::new();
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                draw(ui, &mut actions);
            });
        });
        actions
    }

    fn click(ctx: &egui::Context, pos: egui::Pos2, mut draw: impl FnMut(&mut Ui, &mut Vec<Action>)) -> Vec<Action> {
        frame(ctx, vec![Event::PointerMoved(pos)], &mut draw);
        let button = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(ctx, vec![button(true)], &mut draw);
        frame(ctx, vec![button(false)], &mut draw)
    }

    fn center(ctx: &egui::Context, id: Id) -> Option<egui::Pos2> {
        ctx.read_response(id).map(|r| r.rect.center())
    }

    #[test]
    fn a_secret_is_deleted_only_by_the_second_button_of_its_own_row() {
        let ctx = egui::Context::default();
        look::install_fonts(&ctx);
        let mut view = demo_view();
        view.names = vec!["FIRST".into(), "SECOND".into()];
        view.highlight = Some("SECOND".into());
        frame(&ctx, vec![], |ui, actions| project_view(ui, &mut view, actions));
        let bin = center(&ctx, Id::new(("bin", "SECOND"))).unwrap();
        let confirm = Id::new(("delete", "SECOND"));

        assert!(click(&ctx, bin, |ui, a| project_view(ui, &mut view, a)).is_empty());
        assert_eq!(view.deleting.as_deref(), Some("SECOND"));
        let again = click(&ctx, bin, |ui, a| project_view(ui, &mut view, a));
        assert!(
            matches!(again.as_slice(), [Action::Back]),
            "a double click on the bin must cancel"
        );

        assert!(center(&ctx, Id::new(("delete", "FIRST"))).is_none());
        let confirm = center(&ctx, confirm).unwrap();
        let confirmed = click(&ctx, confirm, |ui, a| project_view(ui, &mut view, a));
        assert!(matches!(confirmed.as_slice(), [Action::DeleteSecret(name)] if name == "SECOND"));

        assert!(view.delete("SECOND", |_, _| bail!("busy")).is_err());
        assert_eq!(view.names, ["FIRST", "SECOND"]);
        let mut removed = Vec::new();
        let deleted = view.delete("SECOND", |project, env| {
            removed.push((project.to_owned(), env.to_owned()));
            Ok(())
        });
        assert!(deleted.unwrap());
        assert_eq!(removed, [("demo".to_owned(), "dev".to_owned())]);
        assert_eq!(view.names, ["FIRST"]);
        assert!(view.deleting.is_none());
    }

    #[test]
    fn cancelling_or_moving_on_in_the_same_frame_as_enter_withdraws_the_confirmation() {
        for other in ["cancel", "environment", "another bin"] {
            let ctx = egui::Context::default();
            look::install_fonts(&ctx);
            let mut view = demo_view();
            view.names.push("OTHER".into());
            view.envs.push("prod".into());
            view.deleting = Some("TOKEN".into());
            let confirm = Id::new(("delete", "TOKEN"));
            let mut draw = |ui: &mut Ui, actions: &mut Vec<Action>| {
                ui.memory_mut(|m| m.request_focus(confirm));
                project_view(ui, &mut view, actions);
            };
            frame(&ctx, vec![], &mut draw);
            let pos = match other {
                "cancel" => center(&ctx, Id::new(("bin", "TOKEN"))).unwrap(),
                "environment" => pos2(300.0, 90.0),
                _ => center(&ctx, Id::new(("bin", "OTHER"))).unwrap(),
            };
            let button = |pressed| Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            frame(&ctx, vec![Event::PointerMoved(pos)], &mut draw);
            frame(&ctx, vec![button(true)], &mut draw);
            let actions = frame(&ctx, vec![button(false), key(Key::Enter)], &mut draw);
            let Some((Action::DeleteSecret(name), earlier)) = actions.split_last() else {
                panic!("{other}: Enter did not reach the focused button");
            };
            let mut view = View::Project(view);
            for action in earlier {
                match (action, &mut view) {
                    (Action::Back, view) => assert!(view.step_back()),
                    (Action::Env(env), View::Project(view)) => view.switch_env(env.clone(), vec!["TOKEN".into()]),
                    _ => panic!("{other}: unexpected action"),
                }
            }
            let View::Project(view) = &mut view else {
                panic!("{other}: left the project");
            };
            let deleted = view.delete(name, |_, env| panic!("{other}: deleted {name} from {env}"));
            assert!(!deleted.unwrap());
        }
    }

    #[test]
    fn a_project_is_deleted_only_once_its_exact_name_is_typed() {
        let ctx = egui::Context::default();
        look::install_fonts(&ctx);
        let mut delete = DeleteView {
            view: demo_view(),
            counts: (0..20).map(|i| (format!("env-{i}"), Some(i))).collect(),
            typed: String::new(),
            focus: true,
        };
        let button = Id::new("delete-project");
        frame(&ctx, vec![], |ui, a| delete_view(ui, &mut delete, a));
        let pos = center(&ctx, button).unwrap();
        assert_eq!(ctx.read_response(button).unwrap().rect.bottom(), 460.0);

        for (typed, allowed) in [
            ("", false),
            ("dem", false),
            ("Demo", false),
            ("demos", false),
            (" demo ", false),
            ("demo", true),
        ] {
            delete.typed = typed.into();
            let clicked = click(&ctx, pos, |ui, a| delete_view(ui, &mut delete, a));
            assert_eq!(
                matches!(clicked.as_slice(), [Action::DeleteProject]),
                allowed,
                "click on {typed:?}"
            );
            delete.focus = true;
            frame(&ctx, vec![], |ui, a| delete_view(ui, &mut delete, a));
            let entered = frame(&ctx, vec![key(Key::Enter)], |ui, a| delete_view(ui, &mut delete, a));
            assert_eq!(
                matches!(entered.as_slice(), [Action::DeleteProject]),
                allowed,
                "Enter on {typed:?}"
            );
            frame(&ctx, vec![released(Key::Enter)], |ui, a| {
                delete_view(ui, &mut delete, a)
            });
        }
    }

    #[test]
    fn a_held_or_modified_enter_never_deletes() {
        let ctx = egui::Context::default();
        look::install_fonts(&ctx);
        let ctrl_enter = || Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::CTRL,
        };
        let mut delete = DeleteView {
            view: demo_view(),
            counts: Vec::new(),
            typed: String::new(),
            focus: true,
        };
        let mut press = |events| frame(&ctx, events, |ui, a| delete_view(ui, &mut delete, a));
        press(vec![]);
        press(vec![Event::Text("dem".into()), key(Key::Enter)]);
        press(vec![]);
        press(vec![Event::Text("o".into())]);
        for target in [DELETE_NAME, "delete-project"] {
            ctx.memory_mut(|m| m.request_focus(Id::new(target)));
            press(vec![]);
            assert!(press(vec![key(Key::Enter)]).is_empty(), "held Enter on {target}");
            press(vec![released(Key::Enter)]);
            ctx.memory_mut(|m| m.request_focus(Id::new(target)));
            press(vec![]);
            assert!(press(vec![ctrl_enter()]).is_empty(), "Ctrl+Enter on {target}");
            press(vec![released(Key::Enter)]);
            ctx.memory_mut(|m| m.request_focus(Id::new(target)));
            press(vec![]);
            assert!(
                matches!(press(vec![key(Key::Enter)]).as_slice(), [Action::DeleteProject]),
                "fresh Enter on {target}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn losing_focus_withdraws_a_deletion_even_when_it_returns_in_the_same_frame() {
        let ctx = egui::Context::default();
        look::install_fonts(&ctx);
        let shared = Shared::new(ctx.clone(), Window::from_hwnd(0), true);
        let mut app = App::new(shared, Err("no vault".into()), Preferences::default());
        let run = |app: &mut App, events| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| app.update_ui(ctx));
        };
        run(&mut app, vec![]);
        for pending in [
            View::Delete(DeleteView {
                view: demo_view(),
                counts: Vec::new(),
                typed: "demo".into(),
                focus: false,
            }),
            View::Project(ProjectView {
                deleting: Some("TOKEN".into()),
                ..demo_view()
            }),
        ] {
            app.view = pending;
            run(&mut app, vec![Event::WindowFocused(false), Event::WindowFocused(true)]);
            assert!(matches!(&app.view, View::Project(view) if view.deleting.is_none()));
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_page_stops_moving_and_repainting_once_it_has_arrived() {
        let ctx = egui::Context::default();
        look::install_fonts(&ctx);
        let shared = Shared::new(ctx.clone(), Window::from_hwnd(0), true);
        let mut app = App::new(shared, Err("no vault".into()), Preferences::default());
        let at = |app: &mut App, time| {
            let input = egui::RawInput {
                time: Some(time),
                ..Default::default()
            };
            let mut entrance = (Vec2::ZERO, 0.0);
            let _ = ctx.run(input, |ctx| entrance = app.entrance(ctx));
            entrance
        };
        app.entering = Some((1.0, 1.0));
        let (shift, opacity) = at(&mut app, 1.0);
        assert!(shift.x > 0.0 && opacity > 0.0 && opacity < 1.0);
        assert_eq!(at(&mut app, 1.2), (Vec2::ZERO, 1.0));
        assert!(app.entering.is_none());
    }

    #[test]
    fn going_back_leaves_a_deletion_before_it_hides_the_window() {
        let mut view = View::Project(demo_view());
        assert!(!view.step_back());
        if let View::Project(project) = &mut view {
            project.deleting = Some("TOKEN".into());
        }
        assert!(view.step_back());
        assert!(matches!(&view, View::Project(project) if project.deleting.is_none()));
        let mut view = View::Delete(DeleteView {
            view: demo_view(),
            counts: Vec::new(),
            typed: "demo".into(),
            focus: false,
        });
        assert!(view.step_back());
        assert!(matches!(&view, View::Project(project) if project.project == "demo"));
        assert!(!view.step_back());
    }

    #[test]
    fn revealed_lines_fit_below_the_name() {
        let ctx = egui::Context::default();
        look::install_fonts(&ctx);
        let mut view = demo_view();
        let value = "first\nsecond\nthird\nfourth";
        view.revealed.insert("TOKEN".into(), Zeroizing::new(value.into()));
        let frame = project_frame(&ctx, &mut view, vec![]);
        let bounds = |name| {
            frame
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == name => Some((t.visual_bounding_rect(), s.clip_rect)),
                    _ => None,
                })
                .unwrap()
        };
        let (text, clip) = bounds(value);
        assert!(text.top() > bounds("TOKEN").0.bottom());
        assert!(clip.contains_rect(text));
    }

    #[test]
    fn revealing_a_long_value_keeps_hide_and_copy_beside_the_key() {
        let ctx = egui::Context::default();
        look::install_fonts(&ctx);
        let mut view = demo_view();
        let buttons =
            |ctx: &egui::Context| ["eye", "copy"].map(|id| ctx.read_response(Id::new((id, "TOKEN"))).map(|r| r.rect));
        view.revealed.clear();
        project_frame(&ctx, &mut view, vec![]);
        let before = buttons(&ctx);
        assert!(before.iter().all(Option::is_some));
        let ctx = egui::Context::default();
        look::install_fonts(&ctx);
        view.revealed
            .insert("TOKEN".into(), Zeroizing::new("line\n".repeat(100)));
        project_frame(&ctx, &mut view, vec![]);
        assert_eq!(buttons(&ctx), before);
    }

    #[test]
    fn opening_a_project_keeps_the_active_environment_visible_after_scrolling() {
        let ctx = egui::Context::default();
        look::install_fonts(&ctx);
        let project = |name: &str| {
            let mut view = demo_view();
            view.project = name.into();
            view.envs.extend((0..6).map(|i| format!("test-{i}")));
            view
        };
        let visible = |view: &mut ProjectView| {
            project_frame(&ctx, view, vec![]).shapes.iter().any(|s| {
                matches!(&s.shape, Shape::Text(t) if t.galley.text() == "dev" && s.clip_rect.contains_rect(t.visual_bounding_rect()))
            })
        };
        let mut first = project("alpha");
        assert!(visible(&mut first));
        project_frame(
            &ctx,
            &mut first,
            vec![
                Event::PointerMoved(pos2(150.0, 98.0)),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(-400.0, 0.0),
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        for _ in 0..15 {
            project_frame(&ctx, &mut first, vec![]);
        }
        assert!(!visible(&mut first));
        assert!(visible(&mut project("beta")));
        assert!(visible(&mut project("alpha")));
    }

    fn galleys_left_after(blank_passes: u8) -> usize {
        let ctx = egui::Context::default();
        look::install_fonts(&ctx);
        let mut view = demo_view();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| project_view(ui, &mut view, &mut Vec::new()));
            });
        }
        drop(view);
        for _ in 0..blank_passes {
            let _ = ctx.run(egui::RawInput::default(), |_| {});
        }
        ctx.fonts(|fonts| fonts.num_galleys_in_cache())
    }

    struct Bar {
        ctx: egui::Context,
        projects: Vec<String>,
        query: String,
        selected: usize,
        focus_search: bool,
    }

    impl Bar {
        fn new() -> Bar {
            let ctx = egui::Context::default();
            look::install_fonts(&ctx);
            let mut bar = Bar {
                ctx,
                projects: vec!["alpha".to_owned(), "orbit".to_owned()],
                query: String::new(),
                selected: 0,
                focus_search: true,
            };
            bar.frame(Vec::new());
            bar
        }

        fn frame(&mut self, events: Vec<Event>) -> (Vec<String>, bool) {
            let mut seen = (Vec::new(), false);
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let _ = self.ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let bar = search_bar(
                        ui,
                        &self.projects,
                        &[],
                        &mut self.query,
                        &mut self.selected,
                        &mut self.focus_search,
                        &mut Vec::new(),
                    );
                    seen = (bar.hits.iter().map(|h| h.name().to_owned()).collect(), bar.enter);
                });
            });
            seen
        }
    }

    fn released(key: Key) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }

    fn key(key: Key) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }

    #[test]
    fn search_hits_follow_the_text_typed_in_the_same_frame() {
        let mut bar = Bar::new();
        let (hits, _) = bar.frame(vec![Event::Text("o".to_owned())]);
        assert_eq!(bar.query, "o");
        assert_eq!(hits, ["orbit"]);
        let (hits, enter) = bar.frame(vec![Event::Text("r".to_owned()), key(Key::Enter)]);
        assert_eq!(hits, ["orbit"]);
        assert!(enter);
    }

    #[test]
    fn arrows_keep_search_focus_while_selecting_a_result() {
        let mut bar = Bar::new();
        bar.projects.push("omega".to_owned());
        bar.frame(vec![Event::Text("o".to_owned())]);
        bar.frame(vec![key(Key::ArrowDown)]);
        assert_eq!(bar.selected, 1);
        assert!(bar.ctx.memory(|m| m.has_focus(Id::new(SEARCH))));
        let (_, enter) = bar.frame(vec![key(Key::Enter)]);
        assert!(enter);
    }

    #[test]
    fn tab_completes_and_keeps_the_search_focused() {
        let mut bar = Bar::new();
        bar.frame(vec![Event::Text("or".to_owned())]);
        let (hits, _) = bar.frame(vec![key(Key::Tab)]);
        assert_eq!(bar.query, "orbit");
        assert_eq!(hits, ["orbit"]);
        bar.frame(Vec::new());
        assert!(bar.ctx.memory(|m| m.has_focus(Id::new(SEARCH))));
        bar.frame(vec![Event::Text("x".to_owned())]);
        assert_eq!(bar.query, "orbitx");
    }

    #[test]
    fn the_thin_scrollbar_survives_a_frame() {
        let ctx = egui::Context::default();
        look::install_style(&ctx);
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        let scroll = ctx.style().spacing.scroll;
        assert!(scroll.floating);
        assert!((scroll.floating_width - 3.0).abs() < f32::EPSILON);
        assert!((scroll.bar_width - 5.0).abs() < f32::EPSILON);
    }

    #[test]
    fn hiding_leaves_no_laid_out_value_behind() {
        assert!(galleys_left_after(BLANK_PASSES - 1) > 0);
        assert_eq!(galleys_left_after(BLANK_PASSES), 0);
    }
}
