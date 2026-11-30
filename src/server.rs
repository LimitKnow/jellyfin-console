use crate::windows_support as win;
use anyhow::{Context, Result, bail, ensure};
use roxmltree::Document;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    cell::RefCell,
    env, fs, io, mem,
    net::{SocketAddr, TcpStream},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    ptr, slice,
    time::Duration,
};
use ureq::Agent;
use url::Url;
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_ACCESS_DENIED, GetLastError, INVALID_HANDLE_VALUE, LocalFree},
    Globalization::CP_OEMCP,
    Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData},
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        Registry::HKEY_LOCAL_MACHINE,
        Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
    },
};
use zeroize::{Zeroize, Zeroizing};

const LEGACY_STARTUP_TASK: &str = "\\Jellyfin 4K LAN";
const CLIENT_HEADER: &str = concat!(
    "MediaBrowser Client=\"Jellyfin Windows Console\", Device=\"Windows\", ",
    "DeviceId=\"jellyfin-windows-rust-console\", Version=\"",
    env!("CARGO_PKG_VERSION"),
    "\""
);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub struct Server {
    pub root: PathBuf,
    pub state: PathBuf,
    executable: PathBuf,
    pub data: PathBuf,
    config: PathBuf,
    network: Result<Network, String>,
    service_managed: bool,
    instance_id: RefCell<Option<String>>,
    http: Agent,
}

#[derive(Clone)]
pub struct Network {
    port: u16,
    base_path: String,
    pub address: String,
}

impl Network {
    pub fn allows_url(&self, raw: &str) -> bool {
        if raw == "about:blank" {
            return true;
        }
        let Ok(url) = Url::parse(raw) else {
            return false;
        };
        url.scheme() == "http"
            && url.host_str() == Some("127.0.0.1")
            && url.port_or_known_default() == Some(self.port)
            && url.username().is_empty()
            && url.password().is_none()
            && (self.base_path.is_empty()
                || url.path() == self.base_path
                || url
                    .path()
                    .strip_prefix(&self.base_path)
                    .is_some_and(|part| part.starts_with('/')))
    }
}

#[derive(Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    Unconfigured,
    Unavailable { reason: String },
    Stopped,
    Starting,
    Setup,
    Online { version: String },
}

pub struct Account {
    pub name: String,
    pub password: Zeroizing<String>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AccountKind {
    Admin,
    Phone,
}

impl AccountKind {
    pub const ALL: [Self; 2] = [Self::Admin, Self::Phone];

    fn file_name(self) -> &'static str {
        match self {
            Self::Admin => "lan-admin.xml",
            Self::Phone => "phone.xml",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Admin => "网页管理",
            Self::Phone => "手机播放",
        }
    }
}

impl Server {
    pub fn new() -> Result<Self> {
        let local_app_data =
            PathBuf::from(env::var_os("LOCALAPPDATA").context("找不到 Windows 应用数据目录")?);
        let state = local_app_data.join("JellyfinRustConsole");
        fs::create_dir_all(&state)?;
        let root = deployment_root(&local_app_data, &state)?;
        Ok(Self::for_directory(root, state))
    }

    fn for_directory(root: PathBuf, state: PathBuf) -> Self {
        let root = normalize_root(root);
        let executable = [
            root.join(r"app\jellyfin\jellyfin.exe"),
            root.join("jellyfin.exe"),
            root.join(r"system\jellyfin.exe"),
            root.join(r"jellyfin\jellyfin.exe"),
            root.join(r"Server\jellyfin.exe"),
        ]
        .into_iter()
        .find(|path| path.is_file())
        .unwrap_or_else(|| root.join(r"app\jellyfin\jellyfin.exe"));
        let service = registered_service(&executable);
        let installed = installed_data_directory(&executable, service.as_deref());
        let data = data_directory(
            &root,
            &executable,
            env_path("JELLYFIN_DATA_DIR"),
            installed,
            state
                .parent()
                .map(|parent| parent.join("jellyfin"))
                .as_deref(),
        );
        let config = env_path("JELLYFIN_CONFIG_DIR")
            .or_else(|| {
                service
                    .as_deref()
                    .and_then(|args| argument_directory(args, "--configdir", "-C"))
            })
            .unwrap_or_else(|| data.join("config"));
        let network = read_network(&config).map_err(|error| format!("{error:#}"));
        let http = Agent::new_with_config(
            Agent::config_builder()
                .proxy(None)
                .max_redirects(0)
                .timeout_global(Some(Duration::from_secs(3)))
                .build(),
        );
        Self {
            root,
            state,
            executable,
            data,
            config,
            network,
            service_managed: service.is_some(),
            instance_id: RefCell::new(None),
            http,
        }
    }

    pub fn select(&self, root: PathBuf) -> Result<Self> {
        let selected = Self::for_directory(root, self.state.clone());
        ensure!(
            selected.executable.is_file(),
            "这个目录里没有找到 jellyfin.exe。请选择服务端目录或 jellyfin.exe 所在的文件夹。"
        );
        selected
            .network
            .as_ref()
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        let file = self.state.join("deployment-dir.txt");
        let pending = file.with_extension("tmp");
        fs::write(&pending, selected.root.to_string_lossy().as_bytes())?;
        fs::rename(pending, file).context("无法保存服务端目录")?;
        Ok(selected)
    }

    pub fn network(&self) -> Option<&Network> {
        self.network.as_ref().ok()
    }

    pub fn has_server(&self) -> bool {
        self.executable.is_file()
    }

    pub fn can_start(&self) -> bool {
        self.has_server() && self.network.is_ok() && !self.service_managed
    }

    pub fn has_media_dir(&self) -> bool {
        self.root.join("media").is_dir()
    }

    pub fn status(&self) -> Status {
        if !self.has_server() {
            return Status::Unconfigured;
        }
        let network = match &self.network {
            Ok(network) => network,
            Err(reason) => {
                return Status::Unavailable {
                    reason: reason.clone(),
                };
            }
        };
        let process = process_state(&self.executable);
        let process_running = process == ProcessState::ExactMatch
            || (self.service_managed && process == ProcessState::AccessDeniedSameName);
        if !process_running && !listening(network.port) {
            return Status::Stopped;
        }
        let public_info = self
            .http
            .get(format!("{}/System/Info/Public", network.address))
            .call()
            .and_then(|mut response| response.body_mut().read_json::<Value>());
        if let Ok(info) = public_info {
            match info["StartupWizardCompleted"].as_bool() {
                Some(true) => {
                    let mut instance = self.instance_id.borrow_mut();
                    if instance.is_none() {
                        *instance = fs::read_to_string(self.data.join(r"data\device.txt"))
                            .ok()
                            .map(|value| {
                                value.trim_start_matches('\u{feff}').trim().replace('-', "")
                            })
                            .filter(|value| !value.is_empty());
                    }
                    if instance.is_none() && process_running {
                        return Status::Unavailable {
                            reason: "无法确认正在运行的 Jellyfin 的数据目录。请检查数据目录权限，或设置 JELLYFIN_DATA_DIR。".to_owned(),
                        };
                    }
                    let verified = instance.as_ref().is_some_and(|expected| {
                        info["Id"]
                            .as_str()
                            .unwrap_or("")
                            .replace('-', "")
                            .eq_ignore_ascii_case(expected)
                    });
                    if instance.is_some() && !verified {
                        return Status::Unavailable {
                            reason: "端口上的 Jellyfin 与所选数据目录不匹配。".to_owned(),
                        };
                    }
                    if !process_running && !verified {
                        return port_busy(network.port);
                    }
                    return Status::Online {
                        version: info["Version"].as_str().unwrap_or("").to_owned(),
                    };
                }
                Some(false) if process_running && !setup_completed(&self.config) => {
                    return Status::Setup;
                }
                None => {}
                Some(false) => {}
            }
        }
        if process_running {
            Status::Starting
        } else {
            port_busy(network.port)
        }
    }

    pub fn start(&self) -> Result<()> {
        ensure!(
            self.executable.is_file(),
            "找不到 Jellyfin 程序：{}\n请在设置中重新选择服务端目录。",
            self.executable.display()
        );
        ensure!(
            !self.service_managed,
            "此 Jellyfin 由 Windows 服务管理，请通过服务管理器启动"
        );
        if process_state(&self.executable) == ProcessState::ExactMatch {
            return Ok(());
        }
        let network = self
            .network
            .as_ref()
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        ensure!(
            !listening(network.port),
            "本机端口 {} 已被其他进程占用。",
            network.port
        );
        let mut command = Command::new(&self.executable);
        command
            .current_dir(self.executable.parent().context("程序位置无效")?)
            .arg("--datadir")
            .arg(&self.data)
            .arg("--configdir")
            .arg(&self.config)
            .creation_flags(CREATE_NO_WINDOW);
        if self.root.join(r"app\jellyfin\jellyfin.exe").is_file() {
            let temp = self.data.join("tmp");
            fs::create_dir_all(&temp).context("无法创建 Jellyfin 临时文件目录")?;
            command.env("TMP", &temp).env("TEMP", &temp);
        }
        self.instance_id.borrow_mut().take();
        command.spawn().context("启动 Jellyfin 失败")?;
        Ok(())
    }

    pub fn stop(&self) -> Result<()> {
        ensure!(
            matches!(self.status(), Status::Online { .. }),
            "Jellyfin 管理接口尚未就绪"
        );
        let address = &self.network().context("找不到当前服务的本机地址")?.address;
        let admin = self.account(AccountKind::Admin)?;
        #[derive(Serialize)]
        #[serde(rename_all = "PascalCase")]
        struct Login<'a> {
            username: &'a str,
            pw: &'a str,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Auth {
            access_token: String,
        }
        let body = Zeroizing::new(serde_json::to_vec(&Login {
            username: &admin.name,
            pw: &admin.password,
        })?);
        let auth: Auth = self
            .http
            .post(format!("{address}/Users/AuthenticateByName"))
            .header("Authorization", CLIENT_HEADER)
            .header("Content-Type", "application/json")
            .send(body.as_slice())
            .context("Jellyfin 拒绝了保存的管理员凭据")?
            .body_mut()
            .read_json()?;
        let token = Zeroizing::new(auth.access_token);
        ensure!(!token.is_empty(), "没有收到管理员访问令牌");
        let header = Zeroizing::new(format!("{CLIENT_HEADER}, Token=\"{}\"", token.as_str()));
        self.http
            .post(format!("{address}/System/Shutdown"))
            .header("Authorization", header.as_str())
            .send_empty()
            .context("Jellyfin 拒绝了关机请求")?;
        Ok(())
    }

    pub fn account(&self, kind: AccountKind) -> Result<Account> {
        self.account_optional(kind)?
            .with_context(|| format!("找不到 credentials\\{}，请先保存对应凭据", kind.file_name()))
    }

    pub fn account_optional(&self, kind: AccountKind) -> Result<Option<Account>> {
        let file = self.root.join("credentials").join(kind.file_name());
        let xml = match fs::read_to_string(&file) {
            Ok(xml) => xml,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| format!("无法读取 {}", kind.file_name()));
            }
        };
        let doc = Document::parse(xml.trim_start_matches('\u{feff}'))
            .with_context(|| format!("{} 的 XML 格式无效", kind.file_name()))?;
        let field = |tag, name| {
            doc.descendants()
                .find(|node| node.has_tag_name(tag) && node.attribute("N") == Some(name))
                .and_then(|node| node.text())
                .context("登录信息格式无效")
        };
        let name = field("S", "UserName")?.to_owned();
        let password = dpapi_password(field("SS", "Password")?)
            .with_context(|| format!("无法解密 {}", kind.file_name()))?;
        Ok(Some(Account { name, password }))
    }

    pub fn open_media(&self) -> Result<()> {
        let media = self.root.join("media");
        ensure!(
            media.is_dir(),
            "当前部署没有 media 目录。实际片库路径可在 Jellyfin 网页后台查看。"
        );
        win::open_target(media.as_os_str()).context("打开片库目录失败")
    }

    pub fn startup_enabled(&self) -> Result<bool> {
        ensure!(self.can_start(), "请选择可由控制台启动的本机 Jellyfin");
        Ok(self.owns_startup_command()? || self.legacy_startup_enabled()?.unwrap_or(false))
    }

    fn owns_startup_command(&self) -> Result<bool> {
        let Some(command) = win::startup_command()? else {
            return Ok(false);
        };
        let args = win::command_args(&win::expand_environment(&command)?)?;
        Ok(
            matches!(args.as_slice(), [exe, flag] if flag == "--start-server" && same_path(exe, &env::current_exe()?)),
        )
    }

    fn legacy_startup_enabled(&self) -> Result<Option<bool>> {
        let output = schedule(&["/Query", "/TN", LEGACY_STARTUP_TASK, "/XML"])?;
        if !output.status.success() {
            return Ok(None);
        }
        let xml = win::decode_task_xml(&output.stdout, CP_OEMCP)?;
        let doc = Document::parse(xml.trim_start_matches('\u{feff}'))?;
        let script = self.root.join("Start-Jellyfin.ps1");
        let mut matches = false;
        for exec in doc.descendants().filter(|node| node.has_tag_name("Exec")) {
            let field = |name| {
                exec.children()
                    .find(|node| node.has_tag_name(name))
                    .and_then(|node| node.text())
                    .unwrap_or("")
            };
            let command = win::expand_environment(field("Command"))?;
            let args = argument_list(field("Arguments"))?;
            let direct = same_path(command.trim_matches('"'), &self.executable)
                && argument_directory(&args, "--datadir", "-d")
                    .is_none_or(|directory| same_path(&directory.to_string_lossy(), &self.data));
            let legacy_script = args
                .windows(2)
                .any(|pair| pair[0].eq_ignore_ascii_case("-File") && same_path(&pair[1], &script));
            if direct || legacy_script {
                matches = true;
                break;
            }
        }
        if !matches {
            return Ok(None);
        }
        let setting = doc
            .descendants()
            .find(|node| node.has_tag_name("Settings"))
            .and_then(|settings| {
                settings
                    .children()
                    .find(|node| node.has_tag_name("Enabled"))
            })
            .and_then(|enabled| enabled.text());
        Ok(Some(!setting.is_some_and(|value| {
            value.trim().eq_ignore_ascii_case("false") || value.trim() == "0"
        })))
    }

    pub fn set_startup(&self, enabled: bool) -> Result<bool> {
        ensure!(self.can_start(), "请选择可由控制台启动的本机 Jellyfin");
        let legacy_active = self.legacy_startup_enabled()?.unwrap_or(false);
        let owned = self.owns_startup_command()?;
        if legacy_active {
            change_legacy_startup(false)?;
        }
        let update = if enabled {
            let exe = env::current_exe()?;
            win::set_startup_command(Some(&format!("\"{}\" --start-server", exe.display())))
        } else if owned {
            win::set_startup_command(None)
        } else {
            Ok(())
        };
        if let Err(error) = update {
            if legacy_active {
                change_legacy_startup(true).context("恢复旧启动任务失败")?;
            }
            return Err(error);
        }
        self.startup_enabled()
    }
}

fn normalize_root(root: PathBuf) -> PathBuf {
    if let Some(parent) = root.parent()
        && let Some(name) = root.file_name()
    {
        if name.eq_ignore_ascii_case("jellyfin")
            && parent
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("app"))
            && let Some(deployment) = parent.parent()
        {
            return deployment.to_path_buf();
        }
        if name.eq_ignore_ascii_case("app") && root.join(r"jellyfin\jellyfin.exe").is_file()
            || name.eq_ignore_ascii_case("system") && root.join("jellyfin.exe").is_file()
            || name.eq_ignore_ascii_case("jellyfin")
                && parent.join("data").is_dir()
                && root.join("jellyfin.exe").is_file()
        {
            return parent.to_path_buf();
        }
    }
    root
}

fn data_directory(
    root: &Path,
    executable: &Path,
    explicit: Option<PathBuf>,
    installed: Option<PathBuf>,
    local_default: Option<&Path>,
) -> PathBuf {
    if let Some(directory) = explicit {
        return directory;
    }
    let adjacent = root.join("data");
    if adjacent.is_dir() && !root.join(r"config\network.xml").is_file() {
        return adjacent;
    }
    if root.join("config").is_dir() {
        return root.to_path_buf();
    }
    if let Some(directory) = installed {
        return directory;
    }
    if executable == root.join("jellyfin.exe")
        && !adjacent.exists()
        && let Some(directory) = local_default
        && directory.join(r"config\system.xml").is_file()
    {
        return directory.to_path_buf();
    }
    adjacent
}

fn env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn argument_list(arguments: &str) -> Result<Vec<String>> {
    let arguments = win::expand_environment(arguments)?;
    Ok(win::command_args(&format!("launcher {arguments}"))?
        .into_iter()
        .skip(1)
        .collect())
}

fn argument_directory(args: &[String], long: &str, short: &str) -> Option<PathBuf> {
    args.iter().enumerate().find_map(|(index, arg)| {
        let value = if arg.eq_ignore_ascii_case(long) || arg.eq_ignore_ascii_case(short) {
            args.get(index + 1)?.as_str()
        } else {
            let (key, value) = arg.split_once('=')?;
            if !key.eq_ignore_ascii_case(long) {
                return None;
            }
            value
        };
        let path = PathBuf::from(value);
        path.is_absolute().then_some(path)
    })
}

fn registered_service(executable: &Path) -> Option<Vec<String>> {
    for name in ["Jellyfin", "JellyfinServer"] {
        let key = format!(r"SYSTEM\CurrentControlSet\Services\{name}");
        let parameters = format!(r"{key}\Parameters");
        let value = |key, name| {
            win::registry_string(HKEY_LOCAL_MACHINE, key, name)
                .ok()
                .flatten()
        };
        if let Some(image) = value(&key, "ImagePath")
            && let Ok(path) = win::expand_environment(&image)
            && let Ok(args) = win::command_args(&path)
            && args.first().is_some_and(|arg| same_path(arg, executable))
        {
            return Some(args.into_iter().skip(1).collect());
        }
        if let Some(application) = value(&parameters, "Application")
            && let Ok(application) = win::expand_environment(&application)
            && same_path(application.trim_matches('"'), executable)
        {
            return Some(
                value(&parameters, "AppParameters")
                    .and_then(|args| argument_list(&args).ok())
                    .unwrap_or_default(),
            );
        }
    }
    None
}

fn installed_data_directory(executable: &Path, service: Option<&[String]>) -> Option<PathBuf> {
    if let Some(args) = service
        && let Some(directory) = argument_directory(args, "--datadir", "-d")
    {
        return Some(directory);
    }
    for key in [
        r"SOFTWARE\WOW6432Node\Jellyfin\Server",
        r"SOFTWARE\Jellyfin\Server",
    ] {
        let value = |name| {
            win::registry_string(HKEY_LOCAL_MACHINE, key, name)
                .ok()
                .flatten()
                .and_then(|path| win::expand_environment(&path).ok())
                .map(PathBuf::from)
        };
        if let Some(install) = value("InstallFolder")
            && [
                install.join("jellyfin.exe"),
                install.join(r"Server\jellyfin.exe"),
            ]
            .iter()
            .any(|path| same_path(&path.to_string_lossy(), executable))
        {
            return value("DataFolder")
                .filter(|path| path.is_absolute())
                .or_else(|| env_path("ProgramData").map(|folder| folder.join(r"Jellyfin\Server")));
        }
    }
    let stock_install = ["ProgramFiles", "ProgramFiles(x86)"]
        .into_iter()
        .any(|name| {
            env::var_os(name).is_some_and(|folder| {
                same_path(
                    &PathBuf::from(folder)
                        .join(r"Jellyfin\Server\jellyfin.exe")
                        .to_string_lossy(),
                    executable,
                )
            })
        });
    if stock_install || service.is_some() {
        return env_path("ProgramData").map(|folder| folder.join(r"Jellyfin\Server"));
    }
    None
}

fn setup_completed(config: &Path) -> bool {
    fs::read_to_string(config.join("system.xml"))
        .ok()
        .is_some_and(|xml| {
            Document::parse(xml.trim_start_matches('\u{feff}'))
                .ok()
                .is_some_and(|doc| {
                    doc.root_element().children().any(|node| {
                        node.has_tag_name("IsStartupWizardCompleted")
                            && node.text().is_some_and(is_true)
                    })
                })
        })
}

fn port_busy(port: u16) -> Status {
    Status::Unavailable {
        reason: format!("本机端口 {port} 已被其他进程占用。"),
    }
}

fn read_network(config: &Path) -> Result<Network> {
    let mut port = 8096;
    let mut base = String::new();
    let file = config.join("network.xml");
    match fs::read_to_string(&file) {
        Ok(content) => {
            let doc = Document::parse(content.trim_start_matches('\u{feff}'))
                .context("Jellyfin 的 network.xml 无效")?;
            let field = |name| {
                doc.root_element()
                    .children()
                    .find(|node| node.has_tag_name(name))
                    .and_then(|node| node.text())
                    .map(str::trim)
            };
            ensure!(
                !field("RequireHttps").is_some_and(is_true),
                "此服务要求 HTTPS。控制台需要可用的本机 HTTP 地址。"
            );
            if let Some(value) = field("InternalHttpPort") {
                port = value.parse::<u16>().context("Jellyfin 的 HTTP 端口无效")?;
                ensure!(port != 0, "Jellyfin 的 HTTP 端口不能为 0");
            }
            if let Some(value) = field("BaseUrl") {
                let value = value.trim_matches('/');
                if !value.is_empty() {
                    ensure!(
                        value.split('/').all(|part| !matches!(part, "" | "." | "..")
                            && part
                                .bytes()
                                .all(|ch| ch.is_ascii_alphanumeric() || b"-._~".contains(&ch))),
                        "Jellyfin 的 Base URL 含有无法识别的字符"
                    );
                    base = format!("/{value}");
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("无法读取 Jellyfin 的 network.xml"),
    }
    Ok(Network {
        port,
        address: if port == 80 {
            format!("http://127.0.0.1{base}")
        } else {
            format!("http://127.0.0.1:{port}{base}")
        },
        base_path: base,
    })
}

fn is_true(value: &str) -> bool {
    value.trim().eq_ignore_ascii_case("true")
}

fn listening(port: u16) -> bool {
    TcpStream::connect_timeout(
        &SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(150),
    )
    .is_ok()
}

fn same_path(candidate: &str, expected: &Path) -> bool {
    let normalize = |path: &str| {
        let path = path.trim().replace('/', "\\");
        path.strip_prefix(r"\\?\")
            .unwrap_or(&path)
            .trim_end_matches('\\')
            .to_lowercase()
    };
    normalize(candidate) == normalize(&expected.to_string_lossy())
}

fn deployment_root(local_app_data: &Path, state: &Path) -> Result<PathBuf> {
    if let Some(path) = read_deployment_file(&state.join("deployment-dir.txt"))? {
        return Ok(path);
    }
    if let Some(path) = env::var_os("JELLYFIN_DEPLOY_DIR").filter(|path| !path.is_empty()) {
        return Ok(PathBuf::from(path));
    }
    let config = env::current_exe()?.with_file_name("deployment-dir.txt");
    Ok(read_deployment_file(&config)?.unwrap_or_else(|| local_app_data.join("JellyfinLAN")))
}

fn read_deployment_file(config: &Path) -> Result<Option<PathBuf>> {
    match fs::read_to_string(config) {
        Ok(path) => {
            let path = path.trim_start_matches('\u{feff}').trim();
            if !path.is_empty() {
                let path = PathBuf::from(path);
                ensure!(
                    path.is_absolute(),
                    "deployment-dir.txt 应填写完整的部署目录路径"
                );
                return Ok(Some(path));
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("无法读取 deployment-dir.txt"),
    }
    Ok(None)
}

fn schedule(args: &[&str]) -> Result<std::process::Output> {
    Command::new(win::system_binary("schtasks.exe")?)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .context("无法打开 Windows 任务计划程序")
}

fn change_legacy_startup(enabled: bool) -> Result<()> {
    let output = schedule(&[
        "/Change",
        "/TN",
        LEGACY_STARTUP_TASK,
        if enabled { "/ENABLE" } else { "/DISABLE" },
    ])?;
    ensure!(
        output.status.success(),
        "无法读取或更新 Jellyfin 的 Windows 登录自启动任务"
    );
    Ok(())
}

fn dpapi_password(hex_text: &str) -> Result<Zeroizing<String>> {
    let mut encrypted = hex::decode(hex_text.trim())?;
    let input = CRYPT_INTEGER_BLOB {
        cbData: encrypted.len().try_into()?,
        pbData: encrypted.as_mut_ptr(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // PowerShell Export-Clixml encrypts SecureString fields with the current user's DPAPI identity.
    unsafe {
        if CryptUnprotectData(
            &input,
            ptr::null_mut(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        ) == 0
        {
            bail!("当前 Windows 用户无法解密已保存的密码");
        }
        if output.cbData == 0 {
            LocalFree(output.pbData.cast());
            return Ok(Zeroizing::new(String::new()));
        }
        ensure!(!output.pbData.is_null(), "DPAPI 未返回密码数据");
        let clear = slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let (pairs, remainder) = clear.as_chunks::<2>();
        let invalid_length = !remainder.is_empty();
        let utf16 = Zeroizing::new(
            pairs
                .iter()
                .copied()
                .map(u16::from_le_bytes)
                .collect::<Vec<_>>(),
        );
        clear.zeroize();
        LocalFree(output.pbData.cast());
        ensure!(!invalid_length, "密码数据的 UTF-16 长度无效");
        Ok(Zeroizing::new(String::from_utf16(&utf16)?))
    }
}

#[derive(PartialEq, Eq)]
enum ProcessState {
    NotFound,
    AccessDeniedSameName,
    ExactMatch,
}

fn process_state(expected: &Path) -> ProcessState {
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return ProcessState::NotFound;
        }
        let mut entry = PROCESSENTRY32W {
            dwSize: mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut next = Process32FirstW(snapshot, &mut entry);
        let mut found = ProcessState::NotFound;
        while next != 0 {
            let end = entry
                .szExeFile
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(entry.szExeFile.len());
            if String::from_utf16_lossy(&entry.szExeFile[..end])
                .eq_ignore_ascii_case("jellyfin.exe")
            {
                let process =
                    OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, entry.th32ProcessID);
                if !process.is_null() {
                    let mut file = [0u16; 1024];
                    let mut size = file.len() as u32;
                    let ok = QueryFullProcessImageNameW(process, 0, file.as_mut_ptr(), &mut size);
                    let error = GetLastError();
                    CloseHandle(process);
                    if ok != 0
                        && same_path(&String::from_utf16_lossy(&file[..size as usize]), expected)
                    {
                        found = ProcessState::ExactMatch;
                        break;
                    }
                    if ok == 0 && error == ERROR_ACCESS_DENIED {
                        found = ProcessState::AccessDeniedSameName;
                    }
                } else if GetLastError() == ERROR_ACCESS_DENIED {
                    found = ProcessState::AccessDeniedSameName;
                }
            }
            next = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Result<Self> {
            let unique = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
            let root = env::temp_dir().join(format!(
                "jellyfin-console-test-{}-{unique}",
                std::process::id()
            ));
            fs::create_dir(&root)?;
            Ok(Self(root))
        }
        fn file(&self, name: &str, content: &str) -> Result<PathBuf> {
            let path = self.0.join(name);
            fs::create_dir_all(path.parent().context("fixture directory")?)?;
            fs::write(&path, content)?;
            Ok(path)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn resolves_supported_executable_layouts() -> Result<()> {
        let fixture = Fixture::new()?;
        let root = fixture.0.join("部署");
        fixture.file(r"部署\app\jellyfin\jellyfin.exe", "")?;
        for dir in [root.clone(), root.join("app"), root.join(r"app\jellyfin")] {
            assert_eq!(normalize_root(dir), root);
        }
        fixture.file(r"portable\system\jellyfin.exe", "")?;
        let portable = fixture.0.join("portable");
        assert_eq!(normalize_root(portable.join("system")), portable);
        fixture.file(r"nested\jellyfin\jellyfin.exe", "")?;
        let nested = fixture.0.join("nested");
        assert_eq!(
            normalize_root(nested.join("jellyfin")),
            nested.join("jellyfin")
        );
        fs::create_dir(nested.join("data"))?;
        assert_eq!(normalize_root(nested.join("jellyfin")), nested);
        fixture.file(r"installed\Server\jellyfin.exe", "")?;
        let installed = fixture.0.join("installed");
        assert_eq!(
            normalize_root(installed.join("Server")),
            installed.join("Server")
        );
        Ok(())
    }

    #[test]
    fn reuses_existing_data_and_keeps_new_portable_layouts_separate() -> Result<()> {
        let fixture = Fixture::new()?;
        let flat = fixture.0.join("flat");
        let executable = fixture.file(r"flat\jellyfin.exe", "")?;
        fixture.file(r"local\jellyfin\config\system.xml", "<Server />")?;
        let local = fixture.0.join(r"local\jellyfin");
        let installed = fixture.0.join(r"ProgramData\Jellyfin\Server");
        let custom = fixture.0.join("custom");
        assert_eq!(
            data_directory(&flat, &executable, None, None, Some(&local)),
            local
        );
        assert_eq!(
            data_directory(
                &flat,
                &executable,
                None,
                Some(installed.clone()),
                Some(&local)
            ),
            installed
        );
        assert_eq!(
            data_directory(
                &flat,
                &executable,
                Some(custom.clone()),
                Some(installed.clone()),
                Some(&local)
            ),
            custom
        );
        fs::create_dir(flat.join("data"))?;
        assert_eq!(
            data_directory(&flat, &executable, None, None, Some(&local)),
            flat.join("data")
        );
        fixture.file(r"flat\config\network.xml", "<NetworkConfiguration />")?;
        assert_eq!(
            data_directory(&flat, &executable, None, None, Some(&local)),
            flat
        );
        let portable = fixture.0.join("portable");
        let executable = fixture.file(r"portable\app\jellyfin\jellyfin.exe", "")?;
        assert_eq!(
            data_directory(&portable, &executable, None, None, Some(&local)),
            portable.join("data")
        );
        Ok(())
    }

    #[test]
    fn reads_http_port_and_rejects_unsupported_configuration() -> Result<()> {
        let fixture = Fixture::new()?;
        assert_eq!(read_network(&fixture.0)?.address, "http://127.0.0.1:8096");
        let write = |content: &str| {
            fixture.file(
                "network.xml",
                &format!("<NetworkConfiguration>{content}</NetworkConfiguration>"),
            )
        };
        write("<InternalHttpPort>80</InternalHttpPort><BaseUrl>/jellyfin/server/</BaseUrl>")?;
        assert_eq!(
            read_network(&fixture.0)?.address,
            "http://127.0.0.1/jellyfin/server"
        );
        for rejected in [
            "<RequireHttps>true</RequireHttps>",
            "<RequireHttps> True </RequireHttps>",
            "<InternalHttpPort>0</InternalHttpPort>",
            "<InternalHttpPort>not-a-port</InternalHttpPort>",
            "<BaseUrl>/jf/../invalid</BaseUrl>",
            "<BaseUrl>/invalid?path</BaseUrl>",
        ] {
            write(rejected)?;
            assert!(read_network(&fixture.0).is_err(), "{rejected}");
        }
        Ok(())
    }

    #[test]
    fn navigation_uses_origin_and_base_path_boundaries() -> Result<()> {
        let fixture = Fixture::new()?;
        fixture.file(
            "network.xml",
            "<N><InternalHttpPort>80</InternalHttpPort><BaseUrl>/jf</BaseUrl></N>",
        )?;
        let network = read_network(&fixture.0)?;
        for allowed in [
            "about:blank",
            "http://127.0.0.1/jf",
            "http://127.0.0.1:80/jf/",
            "http://127.0.0.1/jf/web/#/dashboard",
        ] {
            assert!(network.allows_url(allowed), "{allowed}");
        }
        for rejected in [
            "http://127.0.0.1/jf2/",
            "http://127.0.0.1/other",
            "https://127.0.0.1/jf",
            "http://127.0.0.1.evil.com/jf",
            "http://127.0.0.1:8096/jf",
            "http://user@127.0.0.1/jf",
            "file:///jf",
        ] {
            assert!(!network.allows_url(rejected), "{rejected}");
        }
        let network = read_network(&fixture.0.join("missing"))?;
        assert!(network.allows_url("http://127.0.0.1:8096/web/"));
        assert!(!network.allows_url("http://127.0.0.1/web/"));
        Ok(())
    }

    #[test]
    fn deployment_file_accepts_utf8_bom_and_requires_absolute_paths() -> Result<()> {
        let fixture = Fixture::new()?;
        let file = fixture.file("deployment-dir.txt", "\u{feff}D:\\中文\\Jellyfin\r\n")?;
        assert_eq!(
            read_deployment_file(&file)?,
            Some(PathBuf::from(r"D:\中文\Jellyfin"))
        );
        fs::write(&file, "relative\\Jellyfin")?;
        assert!(read_deployment_file(&file).is_err());
        fs::write(&file, "\u{feff}\r\n")?;
        assert_eq!(read_deployment_file(&file)?, None);
        assert_eq!(read_deployment_file(&fixture.0.join("missing"))?, None);
        Ok(())
    }

    #[test]
    fn preserves_quoted_service_arguments_and_localized_paths() -> Result<()> {
        let args = argument_list(
            r#"--datadir "D:\中文\旧数据" --configdir=D:\中文\配置 -File D:\中文\Start-Jellyfin.ps1"#,
        )?;
        assert_eq!(
            argument_directory(&args, "--datadir", "-d"),
            Some(PathBuf::from(r"D:\中文\旧数据"))
        );
        assert_eq!(
            argument_directory(&args, "--configdir", "-C"),
            Some(PathBuf::from(r"D:\中文\配置"))
        );
        assert!(same_path(
            "d:/中文/Start-Jellyfin.ps1",
            Path::new(r"D:\中文\start-jellyfin.ps1")
        ));
        assert!(!same_path(
            "d:/中文/other.ps1",
            Path::new(r"D:\中文\start-jellyfin.ps1")
        ));
        Ok(())
    }

    #[test]
    fn missing_optional_credentials_and_invalid_xml_are_distinct() -> Result<()> {
        let fixture = Fixture::new()?;
        let server = Server::for_directory(fixture.0.clone(), fixture.0.join("state"));
        assert!(server.account_optional(AccountKind::Admin)?.is_none());
        assert!(server.account_optional(AccountKind::Phone)?.is_none());
        assert!(
            format!(
                "{:#}",
                server
                    .account(AccountKind::Admin)
                    .err()
                    .context("missing credential")?
            )
            .contains("lan-admin.xml")
        );
        fixture.file(r"credentials\phone.xml", "<Objs")?;
        assert!(
            format!(
                "{:#}",
                server
                    .account_optional(AccountKind::Phone)
                    .err()
                    .context("invalid XML")?
            )
            .contains("XML 格式无效")
        );
        Ok(())
    }
}
