//! The window's views: home (search and recent projects), one project's secrets, and adding a secret. The vault key
//! and every decrypted value live only in `Open` and the views, which are dropped whenever the window hides.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use eframe::egui::layers::ShapeIdx;
use eframe::egui::text::{CCursor, CCursorRange, LayoutJob};
use eframe::egui::text_edit::TextEditState;
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Event, FocusDirection, Id, Key, Layout, Margin, Modifiers, Rect,
    Response, RichText, ScrollArea, Sense, Shape, TextEdit, TextFormat, Ui, UiBuilder, ViewportCommand, WidgetInfo,
    WidgetType, pos2, vec2,
};
use hushvault::names::{check_case_clash, check_path_name, check_secret_name, check_secret_value, is_prod};
use hushvault::search::{self, Hit};
use hushvault::vault::{self, Usage, Vault};
use hushvault::{clip, crypto, generate, groups};
use zeroize::Zeroizing;

use crate::look::{self, Edge, Icon};
use crate::window::Window;

const TICK: Duration = Duration::from_millis(1500);
const NOTICE: Duration = Duration::from_secs(4);
const BLANK_PASSES: u8 = 2;
const MASK: &str = "••••••••••••";
const SEARCH: &str = "search";
const ADD_PROJECT: &str = "add-project";
const ADD_NAME: &str = "add-name";
const ADD_VALUE: &str = "add-value";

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

    pub fn toggle(&self) {
        if self.showing.load(Ordering::SeqCst) {
            self.hide.store(true, Ordering::SeqCst);
            self.ctx.request_repaint();
        } else {
            self.summon();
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
}

impl Open {
    fn load(home: &Path) -> Result<Open> {
        let vault = Vault::open(home.to_path_buf())?;
        let mut projects = Vec::new();
        let mut envs = BTreeMap::new();
        let mut secret_env: BTreeMap<(String, String), String> = BTreeMap::new();
        for (project, project_envs) in vault::projects(home)? {
            for env in &project_envs {
                let Ok(Some(found)) = vault.read(&project, env) else {
                    continue;
                };
                for name in found.into_keys() {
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
        Ok(Open {
            vault,
            home: home.to_path_buf(),
            projects,
            envs,
            secrets: secret_env.keys().cloned().collect(),
            secret_env,
            usage,
        })
    }

    fn default_env(&self, project: &str) -> String {
        let envs = self.envs.get(project).map(Vec::as_slice).unwrap_or_default();
        if envs.iter().any(|e| e == "dev") || envs.is_empty() {
            "dev".to_owned()
        } else {
            envs[0].clone()
        }
    }

    fn names(&self, project: &str, env: &str) -> Result<Vec<String>> {
        Ok(self
            .vault
            .read(project, env)?
            .map(|s| s.into_keys().collect())
            .unwrap_or_default())
    }

    fn value(&mut self, project: &str, env: &str, name: &str) -> Result<Zeroizing<String>> {
        let mut secrets = self.vault.read(project, env)?.unwrap_or_default();
        let value = secrets
            .remove(name)
            .with_context(|| format!("{name} is no longer in {project}/{env}"))?;
        drop(secrets);
        if self.vault.record_use(project, env, [name]).is_ok() {
            self.usage = self.vault.last_used().unwrap_or_default();
        }
        Ok(value)
    }
}

struct ProjectView {
    project: String,
    envs: Vec<String>,
    env: String,
    names: Vec<String>,
    revealed: BTreeMap<String, Zeroizing<String>>,
    highlight: Option<String>,
    scroll_to_highlight: bool,
    copied: BTreeMap<String, Instant>,
}

impl ProjectView {
    fn switch_env(&mut self, env: String, names: Vec<String>) {
        self.names = names;
        self.env = env;
        self.revealed.clear();
        self.copied.clear();
        self.highlight = None;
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
            error: None,
            focus: Some(Field::Project),
        }
    }
}

enum View {
    Home,
    Project(ProjectView),
    Add(AddView),
}

enum Action {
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
}

type Copied = (String, String, String, Result<(), String>);

pub struct App {
    shared: Arc<Shared>,
    home: Result<PathBuf, String>,
    open: Option<Open>,
    problem: Option<String>,
    view: View,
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
    pub fn new(shared: Arc<Shared>, home: Result<PathBuf, String>) -> App {
        App {
            shared,
            home,
            open: None,
            problem: None,
            view: View::Home,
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
        self.query.clear();
        self.selected = 0;
        self.focus_search = true;
        self.had_focus = false;
        self.notice = None;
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
        let Some(open) = self.open.as_mut() else {
            return;
        };
        match action {
            Action::OpenProject {
                project,
                env,
                highlight,
            } => {
                let env = env.unwrap_or_else(|| open.default_env(&project));
                match open.names(&project, &env) {
                    Ok(names) => {
                        let mut envs = open.envs.get(&project).cloned().unwrap_or_default();
                        if !envs.contains(&env) {
                            envs.push(env.clone());
                            envs.sort();
                        }
                        self.view = View::Project(ProjectView {
                            project,
                            envs,
                            env,
                            names,
                            revealed: BTreeMap::new(),
                            scroll_to_highlight: highlight.is_some(),
                            highlight,
                            copied: BTreeMap::new(),
                        });
                    }
                    Err(e) => self.notice = Some((format!("{e:#}"), Instant::now())),
                }
            }
            Action::OpenAdd => self.view = View::Add(AddView::new()),
            Action::Home => {
                self.notice = None;
                self.view = View::Home;
                self.focus_search = true;
                ctx.data_mut(|d| d.remove::<TextEditState>(Id::new(ADD_VALUE)));
            }
            Action::Env(env) => {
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

fn now_and_offset() -> (i64, i64) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
    let offset = chrono::Local::now().offset().local_minus_utc();
    (now, i64::from(offset))
}

impl eframe::App for App {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !std::mem::replace(&mut self.painted, true) && !self.shared.showing.load(Ordering::SeqCst) {
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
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
                let now = u64::try_from(now_and_offset().0).unwrap_or(0);
                open.usage.insert(vault::usage_key(&project, &env, &name), now);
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
            if focused == Some(true) {
                self.had_focus = true;
            }
            if escape || (self.had_focus && focused == Some(false)) {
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
                ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            }
            return;
        }
        if !self.shared.showing.load(Ordering::SeqCst) {
            return;
        }

        let mut actions = Vec::new();
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
            let full = ui.max_rect();
            ui.painter().rect_filled(full, 14.0, look::BG);
            let inner = full.shrink(14.0);
            ui.scope_builder(UiBuilder::new().max_rect(inner), |ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                match &mut self.view {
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
                    View::Add(add) => add_view(ui, self.open.as_ref(), add, &mut actions),
                }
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

fn notice(ui: &Ui, area: Rect, message: &str) {
    let galley = ui
        .painter()
        .layout(message.to_owned(), look::ui(12.0), look::ERROR, area.width() - 16.0);
    let pos = pos2(area.center().x - galley.size().x / 2.0, area.bottom() - galley.size().y);
    let back = Rect::from_min_size(pos, galley.size()).expand(6.0);
    ui.painter().rect_filled(back, 8.0, look::CARD);
    ui.painter().galley(pos, galley, look::ERROR);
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

fn icon_fill(ui: &Ui, rect: Rect, response: &Response, radius: f32, rest: Color32, lit: Color32, on: bool) {
    let fill = if on {
        lit
    } else {
        rest.lerp_to_gamma(lit, hover(ui, response))
    };
    if fill.a() > 0 {
        ui.painter().rect_filled(rect, radius, fill);
    }
}

fn primary(ui: &Ui, rect: Rect, response: &Response, icon: Icon) {
    let fill = if response.is_pointer_button_down_on() {
        look::PRIMARY_PRESSED
    } else {
        look::PRIMARY.lerp_to_gamma(look::PRIMARY_HOVER, hover(ui, response))
    };
    look::surface(ui.painter(), rect, fill, Edge::None);
    look::icon(ui.painter(), icon, rect.center(), 20.0, look::ON_PRIMARY);
}

fn back_button(ui: &mut Ui) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(42.0, 42.0), Sense::click());
    icon_fill(ui, rect, &response, look::RADIUS, look::CARD, look::CARD2, false);
    look::icon(ui.painter(), Icon::Back, rect.center(), 20.0, look::TEXT);
    named(response, "Back").on_hover_text("Back").clicked()
}

fn project_card(ui: &mut Ui, project: &str, secret: Option<&str>, selected: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 60.0), Sense::click());
    let painter = ui.painter();
    if selected {
        look::surface(painter, rect, look::CARD2, Edge::Selected);
    } else {
        let fill = look::CARD.lerp_to_gamma(look::CARD2, hover(ui, &response));
        look::surface(painter, rect, fill, Edge::Hairline);
    }
    let mono = Rect::from_min_size(pos2(rect.left() + 12.0, rect.top() + 12.0), vec2(36.0, 36.0));
    look::monogram(painter, mono, project);
    let x = mono.right() + 12.0;
    let name = secret.unwrap_or(project);
    let galley = painter.layout_no_wrap(name.to_owned(), look::ui(15.0), look::TEXT);
    let width = galley.size().x;
    let top = rect.center().y - galley.size().y / 2.0;
    painter.galley(pos2(x, top), galley.clone(), look::TEXT);
    if secret.is_some() {
        let dim = painter.layout_no_wrap(project.to_owned(), look::ui(12.0), look::DIM);
        let ascent = |g: &egui::Galley| g.rows[0].row.glyphs.first().map_or(0.0, |glyph| glyph.pos.y);
        let dim_top = top + ascent(&galley) - ascent(&dim);
        painter.galley(pos2(x + width + 8.0, dim_top), dim, look::DIM);
    }
    named(
        response,
        &secret.map_or_else(|| project.to_owned(), |s| format!("{s} in {project}")),
    )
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
        .text_color(look::TEXT)
        .hint_text(RichText::new(hint).color(look::DIM))
        .desired_width(rect.width())
        .margin(Margin::ZERO)
        .password(password)
        .show(&mut child)
}

fn ghost(ui: &Ui, output: &egui::text_edit::TextEditOutput, rest: &str, font: egui::FontId) {
    let pos = output.galley_pos + vec2(output.galley.rect.width() + 2.0, 0.0);
    ui.painter()
        .with_clip_rect(output.text_clip_rect)
        .text(pos, Align2::LEFT_TOP, rest, font, look::GHOST);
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
    let searching = ui.memory(|m| m.focused().is_none_or(|id| id == Id::new(SEARCH)));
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

    let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 42.0), Sense::hover());
    let plus = Rect::from_min_size(pos2(bar.right() - 42.0, bar.top()), vec2(42.0, 42.0));
    let field = Rect::from_min_max(bar.min, pos2(plus.left() - 8.0, bar.bottom()));
    let backing = ui.painter().add(Shape::Noop);
    look::icon(ui.painter(), Icon::Search, look::at(field, 21.0), 18.0, look::DIM);
    let text_rect = Rect::from_min_max(
        pos2(field.left() + 39.0, field.top()),
        pos2(field.right() - 12.0, field.bottom()),
    );
    let output = text_field(ui, text_rect, SEARCH, query, "Search", look::ui(15.0), false);
    if *focus_search {
        output.response.request_focus();
        *focus_search = false;
    }
    ui.painter()
        .set(backing, look::field(field, output.response.has_focus()));
    if *query != entry {
        *selected = 0;
    }
    let hits = search::search(query, projects, secrets);
    if let Some(rest) = hits.first().and_then(|hit| search::completion(query, hit.name())) {
        ghost(ui, &output, rest, look::ui(15.0));
    }
    if down && *selected + 1 < hits.len() {
        *selected += 1;
    }
    if up {
        *selected = selected.saturating_sub(1);
    }
    *selected = (*selected).min(hits.len().saturating_sub(1));

    let plus_response = ui.interact(plus, Id::new("plus"), Sense::click());
    primary(ui, plus, &plus_response, Icon::Plus);
    if named(plus_response, "Add a secret")
        .on_hover_text("Add a secret")
        .clicked()
    {
        actions.push(Action::OpenAdd);
    }
    SearchBar {
        hits,
        enter,
        moved: up || down,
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
        ui.label(RichText::new(problem).color(look::DIM).font(look::ui(13.0)));
        return;
    }
    let Some(open) = open else {
        return;
    };
    let open_hit = |hit: &Hit| match hit {
        Hit::Project(project) => Action::OpenProject {
            project: project.clone(),
            env: None,
            highlight: None,
        },
        Hit::Secret { project, name } => Action::OpenProject {
            project: project.clone(),
            env: open.secret_env.get(&(project.clone(), name.clone())).cloned(),
            highlight: Some(name.clone()),
        },
    };
    if enter && let Some(hit) = hits.get(*selected) {
        actions.push(open_hit(hit));
    }

    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        if query.is_empty() {
            let (now, offset) = now_and_offset();
            for (group, projects) in groups::arrange(&open.projects, &open.usage, now, offset) {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add_space(4.0);
                    ui.label(RichText::new(group.label()).font(look::ui(12.0)).color(look::DIM));
                });
                for project in projects {
                    if project_card(ui, &project, None, false).clicked() {
                        actions.push(Action::OpenProject {
                            project,
                            env: None,
                            highlight: None,
                        });
                    }
                }
            }
        } else {
            ui.add_space(8.0);
            for (i, hit) in hits.iter().enumerate() {
                let response = match hit {
                    Hit::Project(project) => project_card(ui, project, None, i == *selected),
                    Hit::Secret { project, name } => project_card(ui, project, Some(name), i == *selected),
                };
                if i == *selected && moved {
                    response.scroll_to_me(None);
                }
                if response.clicked() {
                    actions.push(open_hit(hit));
                }
            }
        }
    });
}

fn chip(ui: &mut Ui, text: &str, on: bool) -> Response {
    let font = look::ui(13.0);
    let color = if on { look::CHIP_ON_TEXT } else { look::DIM };
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, color);
    let size = galley.size() + vec2(22.0, 10.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let fill = if on {
        look::CHIP_ON
    } else {
        look::CARD.lerp_to_gamma(look::CARD2, hover(ui, &response))
    };
    ui.painter().rect_filled(rect, CornerRadius::same(255), fill);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, color);
    named(response, text)
}

fn project_view(ui: &mut Ui, view: &mut ProjectView, actions: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        if back_button(ui) {
            actions.push(Action::Home);
        }
        let (mono, _) = ui.allocate_exact_size(vec2(36.0, 42.0), Sense::hover());
        look::monogram(
            ui.painter(),
            Rect::from_center_size(mono.center(), vec2(36.0, 36.0)),
            &view.project,
        );
        ui.label(RichText::new(&view.project).font(look::ui(17.0)).color(look::TEXT));
    });
    ui.add_space(6.0);
    if view.envs.len() > 1 {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            for env in &view.envs {
                if chip(ui, env, *env == view.env).clicked() && *env != view.env {
                    actions.push(Action::Env(env.clone()));
                }
            }
        });
        ui.add_space(2.0);
    }
    if view.names.is_empty() {
        ui.add_space(8.0);
        ui.label(RichText::new("No secrets yet").font(look::ui(13.0)).color(look::DIM));
        return;
    }
    let mut repaint_in: Option<Duration> = None;
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        for name in &view.names {
            let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 56.0), Sense::hover());
            let highlighted = view.highlight.as_deref() == Some(name.as_str());
            let painter = ui.painter();
            if highlighted {
                look::surface(painter, row, look::CARD2, Edge::Selected);
                if view.scroll_to_highlight {
                    ui.scroll_to_rect(row, Some(Align::Center));
                    view.scroll_to_highlight = false;
                }
            } else {
                look::surface(painter, row, look::CARD, Edge::Hairline);
            }
            let copy = Rect::from_center_size(pos2(row.right() - 8.0 - 17.0, row.center().y), vec2(34.0, 34.0));
            let eye = copy.translate(vec2(-44.0, 0.0));
            let text = Rect::from_min_max(
                pos2(row.left() + 14.0, row.top()),
                pos2(eye.left() - 10.0, row.bottom()),
            );
            let clip = painter.with_clip_rect(text);
            clip.text(
                pos2(text.left(), row.top() + 10.0),
                Align2::LEFT_TOP,
                name,
                look::ui(12.0),
                look::DIM,
            );
            let revealed = view.revealed.get(name);
            let (shown, spacing) = match revealed {
                Some(value) => (value.as_str(), 0.0),
                None => (MASK, 1.0),
            };
            let job = LayoutJob::single_section(
                shown.to_owned(),
                TextFormat {
                    font_id: look::mono(14.0),
                    color: look::TEXT,
                    extra_letter_spacing: spacing,
                    ..Default::default()
                },
            );
            clip.galley(pos2(text.left(), row.top() + 28.0), clip.layout_job(job), look::TEXT);

            let eye_response = ui.interact(eye, Id::new(("eye", name)), Sense::click());
            let on = revealed.is_some();
            icon_fill(ui, eye, &eye_response, 9.0, Color32::TRANSPARENT, look::CARD2, on);
            look::icon(
                ui.painter(),
                Icon::Eye,
                eye.center(),
                18.0,
                if on { look::TEXT } else { look::DIM },
            );
            let verb = if on { "Hide" } else { "Show" };
            if named(eye_response, &format!("{verb} {name}"))
                .on_hover_text(verb)
                .clicked()
            {
                actions.push(Action::Reveal(name.clone()));
            }

            let copy_response = ui.interact(copy, Id::new(("copy", name)), Sense::click());
            icon_fill(ui, copy, &copy_response, 9.0, Color32::TRANSPARENT, look::CARD2, false);
            let ticked = view.copied.get(name).map(Instant::elapsed).filter(|e| *e < TICK);
            match ticked {
                Some(elapsed) => {
                    look::icon(ui.painter(), Icon::Check, copy.center(), 18.0, look::OK);
                    let left = TICK - elapsed;
                    repaint_in = Some(repaint_in.map_or(left, |r| r.min(left)));
                }
                None => look::icon(ui.painter(), Icon::Copy, copy.center(), 18.0, look::DIM),
            }
            if named(copy_response, &format!("Copy {name}"))
                .on_hover_text("Copy; the clipboard clears in 30 s")
                .clicked()
            {
                actions.push(Action::Copy(name.clone()));
            }
        }
    });
    if let Some(after) = repaint_in {
        ui.ctx().request_repaint_after(after);
    }
}

fn field_box(ui: &mut Ui) -> (Rect, ShapeIdx) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), Sense::hover());
    (rect, ui.painter().add(Shape::Noop))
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

fn field_error(ui: &mut Ui, add: &AddView, field: Field) {
    if let Some((f, message, at)) = &add.error
        && *f == field
        && at.elapsed() < NOTICE
    {
        ui.horizontal_wrapped(|ui| {
            ui.add_space(4.0);
            ui.label(RichText::new(message).font(look::ui(12.0)).color(look::ERROR));
        });
        ui.ctx().request_repaint_after(NOTICE.saturating_sub(at.elapsed()));
    }
}

fn add_view(ui: &mut Ui, open: Option<&Open>, add: &mut AddView, actions: &mut Vec<Action>) {
    let Some(open) = open else {
        return;
    };
    if back_button(ui) {
        actions.push(Action::Home);
    }
    ui.add_space(6.0);
    let focused = |ui: &Ui, id: &str| ui.memory(|m| m.has_focus(Id::new(id)));
    let enter = ui.input(|i| i.key_pressed(Key::Enter));
    if focused(ui, ADD_PROJECT) && ui.input(|i| i.key_pressed(Key::Tab)) {
        let top = project_matches(&open.projects, &add.project)
            .into_iter()
            .next()
            .filter(|top| search::completion(&add.project, top).is_some());
        if let Some(top) = top
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Tab))
        {
            add.project = top;
            move_cursor_to_end(ui.ctx(), ADD_PROJECT, add.project.chars().count());
            ui.memory_mut(|m| m.move_focus(FocusDirection::None));
        }
    }

    let is_new = |project: &str| !project.trim().is_empty() && !open.projects.iter().any(|p| p == project.trim());
    let (rect, backing) = field_box(ui);
    let down = Rect::from_center_size(pos2(rect.right() - 12.0 - 9.0, rect.center().y), vec2(28.0, 28.0));
    let down_response = ui.interact(down, Id::new("pick-project"), Sense::click());
    look::icon(ui.painter(), Icon::Down, down.center(), 18.0, look::DIM);
    if named(down_response, "Projects").on_hover_text("Projects").clicked() {
        add.picking = !add.picking;
    }
    let new_label = ui
        .painter()
        .layout_no_wrap("new".to_owned(), look::ui(13.0), look::CHIP_ON_TEXT);
    let chip = Rect::from_min_size(
        pos2(
            down.left() - 4.0 - new_label.size().x - 22.0,
            rect.center().y - new_label.size().y / 2.0 - 5.0,
        ),
        new_label.size() + vec2(22.0, 10.0),
    );
    let was_new = is_new(&add.project);
    let right = if was_new { chip.left() - 8.0 } else { down.left() - 4.0 };
    let text_rect = Rect::from_min_max(pos2(rect.left() + 12.0, rect.top()), pos2(right, rect.bottom()));
    let output = text_field(
        ui,
        text_rect,
        ADD_PROJECT,
        &mut add.project,
        "Project",
        look::ui(15.0),
        false,
    );
    if add.focus == Some(Field::Project) {
        output.response.request_focus();
        add.focus = None;
    }
    ui.painter()
        .set(backing, look::field(rect, output.response.has_focus()));
    let show_chip = is_new(&add.project);
    if show_chip != was_new {
        ui.ctx().request_repaint();
    }
    if show_chip {
        ui.painter().rect_filled(chip, CornerRadius::same(255), look::CHIP_ON);
        ui.painter()
            .galley(chip.center() - new_label.size() / 2.0, new_label, look::CHIP_ON_TEXT);
    }
    let matches = project_matches(&open.projects, &add.project);
    if output.response.has_focus()
        && let Some(rest) = matches.first().and_then(|top| search::completion(&add.project, top))
    {
        ghost(ui, &output, rest, look::ui(15.0));
    }
    if output.response.lost_focus() && enter {
        add.focus = Some(Field::Name);
    }
    field_error(ui, add, Field::Project);
    if add.picking {
        for project in matches.iter().take(6) {
            let (row, response) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
            let fill = look::CARD.lerp_to_gamma(look::CARD2, hover(ui, &response));
            ui.painter().rect_filled(row, look::RADIUS, fill);
            look::monogram(
                ui.painter(),
                Rect::from_min_size(pos2(row.left() + 8.0, row.top() + 6.0), vec2(28.0, 28.0)),
                project,
            );
            ui.painter().text(
                look::at(row, 46.0),
                Align2::LEFT_CENTER,
                project,
                look::ui(14.0),
                look::TEXT,
            );
            if named(response, project).clicked() {
                add.project.clone_from(project);
                add.picking = false;
                add.focus = Some(Field::Name);
            }
        }
    }

    let (rect, backing) = field_box(ui);
    let output = text_field(
        ui,
        rect.shrink2(vec2(12.0, 0.0)),
        ADD_NAME,
        &mut add.name,
        "Name",
        look::ui(15.0),
        false,
    );
    if add.focus == Some(Field::Name) {
        output.response.request_focus();
        add.focus = None;
    }
    ui.painter()
        .set(backing, look::field(rect, output.response.has_focus()));
    if output.response.lost_focus() && enter {
        add.focus = Some(Field::Value);
    }
    field_error(ui, add, Field::Name);

    let (rect, backing) = field_box(ui);
    let dice = Rect::from_center_size(pos2(rect.right() - 6.0 - 17.0, rect.center().y), vec2(34.0, 34.0));
    let eye = dice.translate(vec2(-42.0, 0.0));
    let eye_response = ui.interact(eye, Id::new("add-eye"), Sense::click());
    icon_fill(
        ui,
        eye,
        &eye_response,
        9.0,
        Color32::TRANSPARENT,
        look::CARD2,
        add.reveal,
    );
    look::icon(
        ui.painter(),
        Icon::Eye,
        eye.center(),
        18.0,
        if add.reveal { look::TEXT } else { look::DIM },
    );
    let verb = if add.reveal { "Hide" } else { "Show" };
    if named(eye_response, &format!("{verb} value"))
        .on_hover_text(verb)
        .clicked()
    {
        add.reveal = !add.reveal;
    }
    let dice_response = ui.interact(dice, Id::new("add-dice"), Sense::click());
    icon_fill(ui, dice, &dice_response, 9.0, Color32::TRANSPARENT, look::CARD2, false);
    look::icon(ui.painter(), Icon::Dice, dice.center(), 18.0, look::TEXT);
    if named(dice_response, "Generate a value")
        .on_hover_text("Generate")
        .clicked()
    {
        actions.push(Action::Generate);
    }
    let text_rect = Rect::from_min_max(
        pos2(rect.left() + 12.0, rect.top()),
        pos2(eye.left() - 8.0, rect.bottom()),
    );
    if ui.memory(|m| m.has_focus(Id::new(ADD_VALUE))) {
        ui.input_mut(|i| i.events.retain(|e| !matches!(e, Event::Copy | Event::Cut)));
    }
    let output = text_field(
        ui,
        text_rect,
        ADD_VALUE,
        &mut *add.value,
        "Value",
        look::mono(14.0),
        !add.reveal,
    );
    if add.focus == Some(Field::Value) {
        output.response.request_focus();
        add.focus = None;
    }
    ui.painter()
        .set(backing, look::field(rect, output.response.has_focus()));
    let submit = output.response.lost_focus() && enter;
    field_error(ui, add, Field::Value);

    ui.add_space(6.0);
    let (save, response) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::click());
    primary(ui, save, &response, Icon::Check);
    if named(response, "Save to dev").on_hover_text("Save to dev").clicked() || submit {
        actions.push(Action::Save);
    }
    field_error(ui, add, Field::Save);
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
            project: "demo".to_owned(),
            envs: vec!["dev".to_owned()],
            env: "dev".to_owned(),
            names: vec!["TOKEN".to_owned()],
            revealed: BTreeMap::from([("TOKEN".to_owned(), Zeroizing::new("Xk3v9QpL2mRt7wZa".to_owned()))]),
            highlight: None,
            scroll_to_highlight: false,
            copied: BTreeMap::new(),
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
