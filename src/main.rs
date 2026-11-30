#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod clipboard;
mod server;
mod windows_support;

use anyhow::{Context, Result};
use clipboard::PasswordClipboard;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use server::{AccountKind, Network, Server, Status};
use std::{
    borrow::Cow,
    cell::RefCell,
    fs,
    os::windows::ffi::{OsStrExt, OsStringExt},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::{Path, PathBuf},
    ptr,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use tao::{
    dpi::{LogicalPosition, LogicalSize, PhysicalSize},
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy},
    platform::windows::{IconExtWindows, WindowBuilderExtWindows, WindowExtWindows},
    window::{Icon as WindowIcon, ResizeDirection, Window, WindowBuilder},
};
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem},
};
use windows::{
    Win32::{
        Foundation::HWND,
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree},
        UI::Shell::{
            FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, IShellItem,
            SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
        },
    },
    core::PCWSTR,
};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, GetLastError, WAIT_OBJECT_0},
    System::Threading::{CreateEventW, CreateMutexW, INFINITE, SetEvent, WaitForSingleObject},
    UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW},
};
use wry::{
    NewWindowResponse, Rect, Theme, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows,
    WebViewExtWindows,
    http::{Request, Response},
};
use zeroize::Zeroizing;

const TITLE: &str = "Jellyfin 本机控制台";
const APP_ICON_RESOURCE_ID: u16 = 1;
const CONSOLE_ORIGIN: &str = "https://jellyfin-console.localhost/";
const RAIL_WIDTH: f64 = 216.0;
const WEB_TOP: f64 = 72.0;
const RESIZE_GUTTER: f64 = 8.0;

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Section {
    Dashboard,
    Overview,
    Settings,
}

#[derive(Deserialize)]
#[serde(tag = "action", content = "value", rename_all = "camelCase")]
enum Input {
    Ready,
    Select(Section),
    ChooseDirectory,
    Start,
    Stop,
    OpenMedia,
    ShowAccounts(u64),
    CloseAccounts,
    RevealPassword(AccountRequest),
    CopyPassword(AccountRequest),
    Startup(bool),
    Tray(bool),
    DarkTheme(bool),
    Reload,
    Minimize,
    ToggleMaximize,
    CloseWindow,
    DragWindow,
    ResizeWindow(Edge),
}

#[derive(Clone, Copy, Deserialize, Serialize)]
struct AccountRequest {
    request: u64,
    account: AccountKind,
}

#[derive(Deserialize)]
enum Edge {
    North,
    South,
    East,
    West,
    NorthEast,
    NorthWest,
    SouthEast,
    SouthWest,
}

impl From<Edge> for ResizeDirection {
    fn from(edge: Edge) -> Self {
        match edge {
            Edge::North => Self::North,
            Edge::South => Self::South,
            Edge::East => Self::East,
            Edge::West => Self::West,
            Edge::NorthEast => Self::NorthEast,
            Edge::NorthWest => Self::NorthWest,
            Edge::SouthEast => Self::SouthEast,
            Edge::SouthWest => Self::SouthWest,
        }
    }
}

enum EventMessage {
    Input(Input),
    State(Status),
    Deployment(Deployment),
    Ui(Value),
    Password(AccountRequest, bool, Result<Zeroizing<String>>),
    OpenExternal(url::Url),
    Restore,
    Exit,
}
enum Work {
    Refresh,
    SetHidden(bool),
    Start,
    Stop,
    OpenMedia,
    Accounts(u64),
    Password(AccountRequest, bool),
    Startup(bool),
    SetDirectory(PathBuf),
}

struct Deployment {
    directory: PathBuf,
    data: PathBuf,
    network: Option<Network>,
    configured: bool,
    can_start: bool,
    has_media_dir: bool,
}

impl From<&Server> for Deployment {
    fn from(server: &Server) -> Self {
        Self {
            directory: server.root.clone(),
            data: server.data.clone(),
            network: server.network().cloned(),
            configured: server.has_server(),
            can_start: server.can_start(),
            has_media_dir: server.has_media_dir(),
        }
    }
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Preferences {
    minimize_to_tray: bool,
    dark_theme: Option<bool>,
}

impl Preferences {
    fn theme(self) -> Theme {
        match self.dark_theme {
            Some(true) => Theme::Dark,
            Some(false) => Theme::Light,
            None => Theme::Auto,
        }
    }

    fn read(file: &Path) -> Self {
        fs::read(file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }
    fn save(self, file: &Path) -> Result<()> {
        let pending = file.with_extension("tmp");
        fs::write(&pending, serde_json::to_vec_pretty(&self)?)?;
        fs::rename(pending, file)?;
        Ok(())
    }
}

fn main() {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--start-server")
    {
        if let Ok(server) = Server::new()
            && let Err(error) = server.start()
        {
            let _ = fs::write(server.state.join("startup-error.txt"), format!("{error:#}"));
        }
        return;
    }
    if let Err(error) = run() {
        let title = wide(TITLE);
        let message = wide(&format!("无法打开 Jellyfin 控制台\n\n{error:#}"));
        unsafe {
            MessageBoxW(
                ptr::null_mut(),
                message.as_ptr(),
                title.as_ptr(),
                MB_ICONERROR,
            );
        }
    }
}

fn run() -> Result<()> {
    let Some(instance) = single_instance()? else {
        return Ok(());
    };
    let server = Server::new()?;
    let settings_file = server.state.join("settings.json");
    let mut preferences = Preferences::read(&settings_file);
    let mut context = WebContext::new(Some(server.state.join("webview")));
    let events = EventLoopBuilder::<EventMessage>::with_user_event().build();
    let proxy = events.create_proxy();
    let window = WindowBuilder::new()
        .with_title(TITLE)
        .with_decorations(false)
        .with_inner_size(LogicalSize::new(1120.0, 740.0))
        .with_min_inner_size(LogicalSize::new(800.0, 560.0))
        .with_window_icon(Some(WindowIcon::from_resource(
            APP_ICON_RESOURCE_ID,
            Some(PhysicalSize::new(16, 16)),
        )?))
        .with_taskbar_icon(Some(WindowIcon::from_resource(APP_ICON_RESOURCE_ID, None)?))
        .with_visible(false)
        .build(&events)?;

    let ui_proxy = proxy.clone();
    let console = WebViewBuilder::new_with_web_context(&mut context)
        .with_https_scheme(true)
        .with_profile_name("Console")
        .with_theme(preferences.theme())
        .with_devtools(false)
        .with_default_context_menus(false)
        .with_custom_protocol("jellyfin-console".into(), |_, request| assets(request))
        .with_navigation_handler(|url| url == CONSOLE_ORIGIN)
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_ipc_handler(move |request: Request<String>| {
            if request.uri() == CONSOLE_ORIGIN
                && let Ok(input) = serde_json::from_str::<Input>(request.body())
            {
                let _ = ui_proxy.send_event(EventMessage::Input(input));
            }
        })
        .with_url(CONSOLE_ORIGIN)
        .with_bounds(full_bounds(&window))
        .build_as_child(&window)?;

    // WebView2 creates its controller with a nested Win32 message pump. Create both views
    // before entering the event loop so controller creation cannot re-enter an input callback.
    let mut deployment = Deployment::from(&server);
    let network = Rc::new(RefCell::new(deployment.network.clone()));
    let navigation_network = Rc::clone(&network);
    let external_proxy = proxy.clone();
    let dashboard = WebViewBuilder::new_with_web_context(&mut context)
        .with_profile_name("Jellyfin")
        .with_theme(preferences.theme())
        .with_devtools(false)
        .with_initialization_script(dashboard_palette()?)
        .with_navigation_handler(move |url| {
            url == "about:blank"
                || navigation_network
                    .borrow()
                    .as_ref()
                    .is_some_and(|network| network.allows_url(&url))
        })
        .with_new_window_req_handler(move |url, _| {
            if let Some(url) = external_url(&url) {
                let _ = external_proxy.send_event(EventMessage::OpenExternal(url));
            }
            NewWindowResponse::Deny
        })
        .with_bounds(dashboard_bounds(&window))
        .with_visible(false)
        .with_url("about:blank")
        .build_as_child(&window)
        .context("无法创建内嵌 Jellyfin 网页")?;

    let menu = Menu::new();
    menu.append(&MenuItem::with_id("restore", "打开控制台", true, None))?;
    menu.append(&MenuItem::with_id("exit", "退出控制台", true, None))?;
    let tray = TrayIconBuilder::new()
        .with_icon(Icon::from_resource(APP_ICON_RESOURCE_ID, None)?)
        .with_tooltip(TITLE)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()?;
    tray.set_visible(preferences.minimize_to_tray)?;
    let menu_proxy = proxy.clone();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        let message = match event.id.0.as_str() {
            "restore" => EventMessage::Restore,
            "exit" => EventMessage::Exit,
            _ => return,
        };
        let _ = menu_proxy.send_event(message);
    }));
    let tray_proxy = proxy.clone();
    TrayIconEvent::set_event_handler(Some(move |event| {
        if matches!(
            event,
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
        ) {
            let _ = tray_proxy.send_event(EventMessage::Restore);
        }
    }));

    let mut restore = RestoreListener::new(instance, proxy.clone());
    let worker = start_worker(server, proxy);
    let mut section = Section::Dashboard;
    let mut accounts_open = None;
    let mut clipboard = PasswordClipboard::default();
    let mut hidden = false;
    let mut page: Option<String> = None;
    let mut dashboard_visible = false;
    let mut maximized = window.is_maximized();
    window.set_visible(true);

    events.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(EventMessage::Input(input)) => match input {
                Input::Ready => {
                    to_ui(
                        &console,
                        json!({"type":"preferences", "value": preferences}),
                    );
                    to_ui(&console, json!({"type":"maximized", "value":maximized}));
                    show_deployment(&console, &deployment);
                    let _ = worker.send(Work::Refresh);
                }
                Input::Minimize if preferences.minimize_to_tray => {
                    hidden = true;
                    window.set_visible(false);
                    let _ = worker.send(Work::SetHidden(true));
                }
                Input::Minimize => window.set_minimized(true),
                Input::ToggleMaximize => window.set_maximized(!window.is_maximized()),
                Input::CloseWindow => {
                    clipboard.clear();
                    restore.shutdown();
                    *flow = ControlFlow::Exit;
                    return;
                }
                Input::DragWindow => {
                    let _ = window.drag_window();
                }
                Input::ResizeWindow(edge) => {
                    if !window.is_maximized() {
                        let _ = window.drag_resize_window(edge.into());
                    }
                }
                Input::Select(next) => section = next,
                Input::ChooseDirectory => match choose_directory(&window, &deployment.directory) {
                    Ok(Some(path)) => {
                        let _ = worker.send(Work::SetDirectory(path));
                    }
                    Ok(None) => to_ui(&console, json!({"type":"directoryDone"})),
                    Err(error) => to_ui(&console, notice(error)),
                },
                Input::Start => {
                    let _ = worker.send(Work::Start);
                }
                Input::Stop => {
                    let _ = worker.send(Work::Stop);
                }
                Input::OpenMedia => {
                    let _ = worker.send(Work::OpenMedia);
                }
                Input::ShowAccounts(request) => {
                    accounts_open = Some(request);
                    let _ = worker.send(Work::Accounts(request));
                }
                Input::CloseAccounts => accounts_open = None,
                Input::RevealPassword(request) => {
                    if accounts_open == Some(request.request) {
                        let _ = worker.send(Work::Password(request, false));
                    }
                }
                Input::CopyPassword(request) => {
                    if accounts_open == Some(request.request) {
                        let _ = worker.send(Work::Password(request, true));
                    }
                }
                Input::Startup(enabled) => {
                    let _ = worker.send(Work::Startup(enabled));
                }
                Input::Tray(enabled) => {
                    let updated = Preferences {
                        minimize_to_tray: enabled,
                        ..preferences
                    };
                    match tray
                        .set_visible(enabled)
                        .context("无法切换托盘图标")
                        .and_then(|_| updated.save(&settings_file))
                    {
                        Ok(()) => preferences = updated,
                        Err(error) => {
                            let _ = tray.set_visible(preferences.minimize_to_tray);
                            to_ui(&console, notice(error));
                        }
                    }
                    to_ui(
                        &console,
                        json!({"type":"preferences", "value": preferences}),
                    );
                }
                Input::DarkTheme(enabled) => {
                    let updated = Preferences {
                        dark_theme: Some(enabled),
                        ..preferences
                    };
                    match console
                        .set_theme(updated.theme())
                        .and_then(|_| dashboard.set_theme(updated.theme()))
                        .context("无法切换主题")
                        .and_then(|_| updated.save(&settings_file))
                    {
                        Ok(()) => preferences = updated,
                        Err(error) => {
                            let _ = console.set_theme(preferences.theme());
                            let _ = dashboard.set_theme(preferences.theme());
                            to_ui(&console, notice(error));
                        }
                    }
                    to_ui(&console, json!({"type":"preferences", "value":preferences}));
                }
                Input::Reload if page.is_some() => {
                    if let Some(url) = &page
                        && let Err(error) = dashboard.load_url(url)
                    {
                        to_ui(&console, notice(error.into()));
                    }
                }
                Input::Reload => {
                    let _ = worker.send(Work::Refresh);
                }
            },
            Event::UserEvent(EventMessage::Deployment(next)) => {
                deployment = next;
                *network.borrow_mut() = deployment.network.clone();
                page = None;
                let _ = dashboard.load_url("about:blank");
                show_deployment(&console, &deployment);
                to_ui(&console, json!({"type":"directoryDone"}));
            }
            Event::UserEvent(EventMessage::State(status)) => {
                let next_page = network
                    .borrow()
                    .as_ref()
                    .and_then(|network| match status {
                        Status::Online { .. } => Some(format!("{}/web/#/dashboard", network.address)),
                        Status::Setup => Some(format!("{}/web/", network.address)),
                        _ => None,
                    });
                to_ui(&console, json!({"type":"status", "value":status}));
                if page != next_page {
                    match dashboard.load_url(next_page.as_deref().unwrap_or("about:blank")) {
                        Ok(()) => page = next_page,
                        Err(error) => to_ui(&console, notice(error.into())),
                    }
                }
            }
            Event::UserEvent(EventMessage::Ui(value)) => {
                to_ui(&console, value);
            }
            Event::UserEvent(EventMessage::Password(request, copy, secret)) => {
                if accounts_open == Some(request.request) {
                    match secret {
                        Ok(secret) if copy => {
                            match clipboard.copy(window.hwnd() as _, &secret) {
                                Ok(()) => to_ui(&console, json!({"type":"passwordCopied", "value":request})),
                                Err(error) => to_ui(&console, json!({"type":"passwordError", "value":request, "message":format!("{error:#}")})),
                            }
                        }
                        Ok(secret) => show_password(&console, request, &secret),
                        Err(error) => to_ui(&console, json!({"type":"passwordError", "value":request, "message":format!("{error:#}")})),
                    }
                }
            }
            Event::UserEvent(EventMessage::OpenExternal(url)) => {
                if let Err(error) = windows_support::open_target(std::ffi::OsStr::new(url.as_str())) {
                    to_ui(&console, notice(error));
                }
            }
            Event::UserEvent(EventMessage::Restore) => {
                hidden = false;
                window.set_visible(true);
                if window.is_minimized() {
                    window.set_minimized(false);
                }
                if maximized {
                    window.set_maximized(true);
                }
                window.set_focus();
                let _ = worker.send(Work::SetHidden(false));
            }
            Event::UserEvent(EventMessage::Exit)
            | Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                clipboard.clear();
                restore.shutdown();
                *flow = ControlFlow::Exit;
                return;
            }
            Event::WindowEvent {
                event: WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. },
                ..
            } => {
                let _ = console.set_bounds(full_bounds(&window));
                let _ = dashboard.set_bounds(dashboard_bounds(&window));
                let next = window.is_maximized();
                if !hidden && !window.is_minimized() && maximized != next {
                    maximized = next;
                    to_ui(&console, json!({"type":"maximized", "value":maximized}));
                }
            }
            Event::MainEventsCleared
                if preferences.minimize_to_tray && !hidden && window.is_minimized() =>
            {
                hidden = true;
                window.set_visible(false);
                let _ = worker.send(Work::SetHidden(true));
            }
            _ => {}
        }
        let show_dashboard =
            page.is_some() && section == Section::Dashboard && accounts_open.is_none() && !hidden;
        if show_dashboard != dashboard_visible && dashboard.set_visible(show_dashboard).is_ok() {
            dashboard_visible = show_dashboard;
        }
    });
}

fn assets(request: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let (mime, body): (&str, &[u8]) = match request.uri().path() {
        "/" => (
            "text/html; charset=utf-8",
            include_bytes!("../ui/index.html"),
        ),
        "/theme.css" => ("text/css; charset=utf-8", include_bytes!("../ui/theme.css")),
        "/app.js" => (
            "application/javascript; charset=utf-8",
            include_bytes!("../ui/app.js"),
        ),
        _ => {
            return Response::builder()
                .status(404)
                .body(Cow::Borrowed(&[] as &[u8]))
                .unwrap();
        }
    };
    Response::builder()
        .header("Content-Type", mime)
        .header(
            "Content-Security-Policy",
            "default-src 'none'; script-src 'self'; style-src 'self'; frame-ancestors 'none'",
        )
        .body(Cow::Borrowed(body))
        .unwrap()
}

fn full_bounds(window: &Window) -> Rect {
    Rect {
        position: LogicalPosition::new(0.0, 0.0).into(),
        size: window.inner_size().into(),
    }
}

fn dashboard_bounds(window: &Window) -> Rect {
    let size = window.inner_size().to_logical::<f64>(window.scale_factor());
    let gutter = if window.is_maximized() {
        0.0
    } else {
        RESIZE_GUTTER
    };
    Rect {
        position: LogicalPosition::new(RAIL_WIDTH, WEB_TOP).into(),
        size: LogicalSize::new(
            (size.width - RAIL_WIDTH - gutter).max(1.0),
            (size.height - WEB_TOP - gutter).max(1.0),
        )
        .into(),
    }
}

fn dashboard_palette() -> Result<String> {
    let css = serde_json::to_string(include_str!("../ui/jellyfin-theme.css"))?;
    Ok(format!(
        r#"(() => {{
        if (location.hostname !== "127.0.0.1" || location.protocol !== "http:") return;
        const apply = () => {{
            const style = document.createElement('style');
            style.id = 'jellyfin-console-material';
            style.textContent = {css};
            document.head.append(style);
        }};
        if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', apply, {{ once: true }});
        else apply();
    }})();"#
    ))
}

fn to_ui(console: &WebView, payload: Value) {
    let _ = console.evaluate_script(&format!("window.receive?.({payload});"));
}

fn notice(error: anyhow::Error) -> Value {
    json!({"type":"notice", "value": format!("{error:#}")})
}

fn external_url(raw: &str) -> Option<url::Url> {
    let url = url::Url::parse(raw).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

fn show_password(console: &WebView, request: AccountRequest, password: &str) {
    if let (Ok(request), Ok(secret)) = (
        serde_json::to_string(&request),
        serde_json::to_string(password),
    ) {
        let secret = Zeroizing::new(secret);
        let script = Zeroizing::new(format!(
            "window.receive?.({{type:'passwordRevealed',value:{request},password:{}}});",
            secret.as_str()
        ));
        let _ = console.evaluate_script(script.as_str());
    }
}

fn show_deployment(console: &WebView, deployment: &Deployment) {
    to_ui(
        console,
        json!({"type":"deployment", "value":{
            "directory":deployment.directory.display().to_string(),
            "dataDirectory":deployment.data.display().to_string(),
            "address":deployment.network.as_ref().map(|network| &network.address),
            "configured":deployment.configured,
            "canStart":deployment.can_start,
            "hasMediaDir":deployment.has_media_dir,
        }}),
    );
}

fn choose_directory(window: &Window, directory: &Path) -> Result<Option<PathBuf>> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetTitle(PCWSTR(wide("选择 Jellyfin 服务端目录").as_ptr()))?;
        dialog.SetOptions(dialog.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
        if directory.is_dir() {
            let path: Vec<u16> = directory.as_os_str().encode_wide().chain([0]).collect();
            if let Ok(folder) =
                SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(path.as_ptr()), None)
            {
                let _ = dialog.SetFolder(&folder);
            }
        }
        match dialog.Show(Some(HWND(window.hwnd() as _))) {
            Ok(()) => {}
            Err(error) if error.code().0 as u32 == 0x800704c7 => return Ok(None),
            Err(error) => return Err(error).context("无法打开文件夹选择器"),
        }
        let selected = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = PathBuf::from(std::ffi::OsString::from_wide(selected.as_wide()));
        CoTaskMemFree(Some(selected.0.cast()));
        Ok(Some(path))
    }
}

fn start_worker(mut server: Server, proxy: EventLoopProxy<EventMessage>) -> mpsc::Sender<Work> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut last_status = None;
        let mut hidden = false;
        let mut transition_until = None;
        let startup = |server: &Server| {
            let _ = proxy.send_event(EventMessage::Ui(json!({
                "type": "startup",
                "value": server.startup_enabled().ok(),
            })));
        };
        let report = |result: Result<()>| {
            if let Err(error) = result {
                let _ = proxy.send_event(EventMessage::Ui(notice(error)));
            }
        };
        loop {
            let moving = transition_until.is_some_and(|until| Instant::now() < until)
                || last_status == Some(Status::Starting);
            let work = if hidden {
                match rx.recv() {
                    Ok(work) => Some(work),
                    Err(_) => break,
                }
            } else {
                match rx.recv_timeout(Duration::from_secs(if moving { 1 } else { 4 })) {
                    Ok(work) => Some(work),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            };
            match work {
                Some(Work::SetHidden(true)) => {
                    hidden = true;
                    continue;
                }
                Some(Work::Refresh | Work::SetHidden(false)) => {
                    hidden = false;
                    last_status = None;
                    startup(&server);
                }
                Some(Work::SetDirectory(path)) => match server.select(path) {
                    Ok(selected) => {
                        server = selected;
                        last_status = None;
                        transition_until = None;
                        let _ =
                            proxy.send_event(EventMessage::Deployment(Deployment::from(&server)));
                        startup(&server);
                    }
                    Err(error) => report(Err(error)),
                },
                Some(Work::Start) => {
                    let result = server.start();
                    if result.is_ok() {
                        transition_until = Some(Instant::now() + Duration::from_secs(20));
                    }
                    report(result);
                }
                Some(Work::Stop) => {
                    let result = server.stop();
                    if result.is_ok() {
                        transition_until = Some(Instant::now() + Duration::from_secs(20));
                    }
                    report(result);
                }
                Some(Work::OpenMedia) => {
                    report(server.open_media());
                    continue;
                }
                Some(Work::Accounts(request)) => {
                    let mut items = Vec::new();
                    let mut errors = Vec::new();
                    for kind in AccountKind::ALL {
                        match server.account_optional(kind) {
                            Ok(Some(account)) => items.push(json!({
                                "account":kind, "label":kind.label(), "name":account.name,
                            })),
                            Ok(None) => {}
                            Err(error) => errors.push(format!("{} · {error:#}", kind.label())),
                        }
                    }
                    if items.is_empty() && errors.is_empty() {
                        errors
                            .push("credentials 目录中没有 lan-admin.xml 或 phone.xml。".to_owned());
                    }
                    let _ = proxy.send_event(EventMessage::Ui(json!({
                        "type":"accounts", "request":request, "value":items, "message":errors.join("\n"),
                    })));
                    continue;
                }
                Some(Work::Password(request, copy)) => {
                    let result = server
                        .account(request.account)
                        .map(|account| account.password);
                    let _ = proxy.send_event(EventMessage::Password(request, copy, result));
                    continue;
                }
                Some(Work::Startup(enabled)) => {
                    report(server.set_startup(enabled).map(|_| ()));
                    startup(&server);
                    continue;
                }
                None => {}
            }
            if hidden {
                continue;
            }
            let status = server.status();
            if last_status.as_ref() != Some(&status) {
                last_status = Some(status.clone());
                if proxy.send_event(EventMessage::State(status)).is_err() {
                    break;
                }
            }
        }
    });
    tx
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

struct Instance {
    _mutex: OwnedHandle,
    signal: Arc<OwnedHandle>,
}

fn single_instance() -> Result<Option<Instance>> {
    unsafe {
        let event_name = wide("Local\\JellyfinRustConsole.Restore");
        let event = CreateEventW(ptr::null(), 0, 0, event_name.as_ptr());
        if event.is_null() {
            return Err(std::io::Error::last_os_error()).context("无法创建控制台恢复事件");
        }
        let signal = OwnedHandle::from_raw_handle(event);
        let mutex_name = wide("Local\\JellyfinRustConsole");
        let mutex = CreateMutexW(ptr::null(), 0, mutex_name.as_ptr());
        let last_error = GetLastError();
        if mutex.is_null() {
            return Err(std::io::Error::from_raw_os_error(last_error as i32).into());
        }
        let mutex = OwnedHandle::from_raw_handle(mutex);
        if last_error == ERROR_ALREADY_EXISTS {
            SetEvent(signal.as_raw_handle());
            return Ok(None);
        }
        Ok(Some(Instance {
            _mutex: mutex,
            signal: Arc::new(signal),
        }))
    }
}

struct RestoreListener {
    instance: Instance,
    cancelled: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl RestoreListener {
    fn new(instance: Instance, proxy: EventLoopProxy<EventMessage>) -> Self {
        let cancelled = Arc::new(AtomicBool::new(false));
        let wait_cancelled = Arc::clone(&cancelled);
        let signal = Arc::clone(&instance.signal);
        let thread = thread::spawn(move || {
            while unsafe { WaitForSingleObject(signal.as_raw_handle(), INFINITE) } == WAIT_OBJECT_0
            {
                if wait_cancelled.load(Ordering::Acquire)
                    || proxy.send_event(EventMessage::Restore).is_err()
                {
                    break;
                }
            }
        });
        Self {
            instance,
            cancelled,
            thread: Some(thread),
        }
    }

    fn shutdown(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.cancelled.store(true, Ordering::Release);
            unsafe { SetEvent(self.instance.signal.as_raw_handle()) };
            let _ = thread.join();
        }
    }
}

impl Drop for RestoreListener {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_links_are_limited_to_web_urls() {
        for url in ["https://jellyfin.org/docs/", "http://127.0.0.1:8096/web/"] {
            assert!(external_url(url).is_some());
        }
        for url in [
            "file:///C:/data",
            "javascript:alert(1)",
            "data:text/plain,hello",
            "https://user:secret@example.com",
            "ms-settings:",
        ] {
            assert!(external_url(url).is_none());
        }
    }
}
