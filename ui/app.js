const headings = { dashboard: '网页管理', overview: '服务概览', settings: '设置' };
const byId = id => document.getElementById(id);
const post = (action, value) => window.ipc.postMessage(JSON.stringify({ action, value }));
const tabs = [...document.querySelectorAll('[data-tab]')];
const startButtons = [...document.querySelectorAll('[data-action="start"]')];
const directoryButtons = [...document.querySelectorAll('[data-action="chooseDirectory"]')];
const mediaButtons = [...document.querySelectorAll('[data-action="openMedia"]')];
const stopButton = document.querySelector('[data-action="stop"]');
const startup = byId('startup');
const tray = byId('tray');
const darkTheme = byId('dark-theme');
const colorScheme = matchMedia('(prefers-color-scheme: dark)');
const accountsDialog = byId('accounts');
const accountList = byId('account-list');
const accountsPending = byId('accounts-pending');
const accountsFeedback = byId('account-feedback');
const stopDialog = byId('stop-confirm');
const maximizeButton = byId('maximize');
let starting = false;
let stopping = false;
let startTimer;
let stopTimer;
let choosingDirectory = false;
let canStart = false;
let accountsRequest = 0;
let server = 'unknown';
let startupSaved = null;
let darkThemeSaved = null;
let toastTimer;

function select(section) {
  if (!headings[section]) return;
  document.documentElement.dataset.section = section;
  byId('heading').textContent = headings[section];
  byId('reload').hidden = section !== 'dashboard';
  for (const tab of tabs) {
    const selected = tab.dataset.tab === section;
    byId(tab.dataset.tab).hidden = !selected;
    if (selected) tab.setAttribute('aria-current', 'page');
    else tab.removeAttribute('aria-current');
  }
  post('select', section);
}

function showToast(message) {
  const toast = byId('toast');
  toast.textContent = message;
  toast.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { toast.hidden = true; }, 5500);
}

function updateButtons() {
  for (const button of startButtons) button.disabled = !canStart || server !== 'stopped' || starting || choosingDirectory;
  stopButton.disabled = server !== 'online' || stopping || choosingDirectory;
  for (const button of directoryButtons) button.disabled = choosingDirectory || starting || stopping;
}

function updateStatus(value) {
  const online = value?.online;
  const unavailable = value?.unavailable;
  server = online ? 'online' : unavailable ? 'unavailable' : value;
  document.body.dataset.state = server;
  const labels = { online: '运行中', setup: '等待初始设置', starting: '正在启动', stopped: '已停止', unconfigured: '未选择服务端', unavailable: '无法接入' };
  const label = labels[server] ?? '正在检查';
  byId('rail-status').textContent = online ? `${label} · ${online.version}` : label;
  byId('service-status').textContent = label;
  byId('service-version').textContent = online?.version || '—';
  const titles = { stopped: 'Jellyfin 已停止', unconfigured: '选择本机 Jellyfin', unavailable: '暂时无法接入 Jellyfin' };
  const descriptions = {
    stopped: canStart ? '启动服务即可进入管理页面。' : '请在 Windows 服务管理器中启动 Jellyfin。',
    unconfigured: '请选择已有的部署目录，或选择 jellyfin.exe 所在的文件夹。',
    unavailable: unavailable?.reason,
  };
  byId('dashboard-title').textContent = titles[server] ?? '正在连接 Jellyfin';
  byId('dashboard-description').textContent = descriptions[server] ?? '管理页面将在服务就绪后加载。';
  byId('dashboard-start').hidden = server !== 'stopped' || !canStart;
  byId('dashboard-choose').hidden = !['unconfigured', 'unavailable'].includes(server);
  if (!['stopped', 'starting'].includes(server)) { starting = false; clearTimeout(startTimer); }
  if (server !== 'online') { stopping = false; clearTimeout(stopTimer); }
  updateButtons();
}

function showAccounts() {
  accountList.replaceChildren();
  accountList.hidden = true;
  accountsFeedback.hidden = true;
  accountsPending.hidden = false;
  accountsPending.textContent = '正在读取本机保存的登录信息…';
  accountsDialog.showModal();
  post('showAccounts', ++accountsRequest);
}

function showAccountFeedback(message) {
  accountsFeedback.textContent = message;
  accountsFeedback.hidden = !message;
}

function installAccounts(message) {
  if (!accountsDialog.open || message.request !== accountsRequest) return;
  message.value.forEach(account => {
    const block = byId('account-template').content.cloneNode(true);
    block.querySelector('.account').dataset.account = account.account;
    block.querySelector('h3').textContent = account.label;
    block.querySelector('code').textContent = account.name;
    const input = block.querySelector('input');
    const request = { request: accountsRequest, account: account.account };
    const reveal = block.querySelector('.reveal');
    reveal.addEventListener('click', () => {
      if (input.type === 'text') {
        input.value = '';
        input.type = 'password';
        reveal.setAttribute('aria-pressed', 'false');
        reveal.textContent = '显示';
      } else {
        reveal.disabled = true;
        post('revealPassword', request);
      }
    });
    block.querySelector('.copy').addEventListener('click', () => post('copyPassword', request));
    input.addEventListener('copy', event => {
      event.preventDefault();
      post('copyPassword', request);
    });
    accountList.append(block);
  });
  accountsPending.hidden = true;
  accountList.hidden = message.value.length === 0;
  showAccountFeedback(message.message);
}

function passwordResponse(message) {
  if (!accountsDialog.open || message.value.request !== accountsRequest) return;
  const row = [...accountList.children].find(item => item.dataset.account === message.value.account);
  if (!row) return;
  const reveal = row.querySelector('.reveal');
  if (message.type === 'passwordRevealed') {
    const input = row.querySelector('input');
    input.value = message.password;
    input.type = 'text';
    reveal.textContent = '隐藏';
    reveal.setAttribute('aria-pressed', 'true');
  } else if (message.type === 'passwordCopied') {
    showAccountFeedback('已复制密码，30 秒后自动清空。本次复制已排除 Windows 剪贴板历史和同步。');
  } else {
    showAccountFeedback(message.message);
  }
  reveal.disabled = false;
}

window.receive = message => {
  switch (message.type) {
    case 'status': updateStatus(message.value); break;
    case 'deployment': {
      const { directory, dataDirectory, address, configured, hasMediaDir } = message.value;
      canStart = message.value.canStart;
      byId('deployment-path').textContent = configured ? directory : '未选择服务端目录';
      byId('data-path').textContent = configured ? dataDirectory : '—';
      byId('service-address').textContent = configured && address ? address : '—';
      for (const button of mediaButtons) button.disabled = !hasMediaDir;
      byId('media-help').textContent = hasMediaDir ? '打开本机视频文件夹' : '可在 Jellyfin 网页后台查看片库路径';
      updateButtons();
      break;
    }
    case 'directoryDone':
      choosingDirectory = false;
      updateButtons();
      break;
    case 'startup':
      startupSaved = message.value;
      startup.checked = startupSaved ?? false;
      startup.disabled = startupSaved === null;
      byId('startup-help').textContent = startupSaved === null ? '选择可由控制台启动的本机服务后可用' : '登录 Windows 时启动当前 Jellyfin 服务';
      break;
    case 'preferences':
      tray.checked = message.value.minimizeToTray;
      darkThemeSaved = message.value.darkTheme ?? null;
      darkTheme.checked = darkThemeSaved ?? colorScheme.matches;
      darkTheme.disabled = false;
      break;
    case 'maximized': {
      document.body.dataset.maximized = String(message.value);
      const label = message.value ? '还原窗口' : '最大化';
      maximizeButton.setAttribute('aria-label', label);
      maximizeButton.title = label;
      break;
    }
    case 'accounts': installAccounts(message); break;
    case 'passwordRevealed':
    case 'passwordCopied':
    case 'passwordError': passwordResponse(message); break;
    case 'notice':
      starting = stopping = choosingDirectory = false;
      clearTimeout(startTimer);
      clearTimeout(stopTimer);
      updateButtons();
      if (startupSaved !== null) { startup.checked = startupSaved; startup.disabled = false; }
      if (accountsDialog.open) showAccountFeedback(message.value);
      else showToast(message.value);
      break;
  }
};

for (const tab of tabs) tab.addEventListener('click', () => select(tab.dataset.tab));
for (const button of document.querySelectorAll('[data-action]')) button.addEventListener('click', () => {
  const action = button.dataset.action;
  if (action === 'showAccounts') { showAccounts(); return; }
  if (action === 'stop') { stopDialog.returnValue = ''; stopDialog.showModal(); return; }
  if (action === 'start') {
    starting = true;
    startTimer = setTimeout(() => {
      starting = false;
      updateButtons();
      showToast('尚未确认 Jellyfin 启动，请检查服务状态。');
    }, 20000);
    updateButtons();
  }
  if (action === 'chooseDirectory') { choosingDirectory = true; updateButtons(); }
  post(action);
});
startup.addEventListener('change', () => { startup.disabled = true; post('startup', startup.checked); });
document.addEventListener('pointerdown', event => {
  if (!event.isPrimary || event.button !== 0) return;
  const edge = event.target.closest('[data-resize]');
  if (edge) {
    event.preventDefault();
    post('resizeWindow', edge.dataset.resize);
  } else if (!event.target.closest('button') && event.target.closest('[data-drag-window]')) {
    event.preventDefault();
    post('dragWindow');
  }
});
tray.addEventListener('change', () => post('tray', tray.checked));
darkTheme.addEventListener('change', () => {
  darkTheme.disabled = true;
  post('darkTheme', darkTheme.checked);
});
colorScheme.addEventListener('change', () => {
  if (darkThemeSaved === null) darkTheme.checked = colorScheme.matches;
});
accountsDialog.addEventListener('close', () => {
  for (const input of accountList.querySelectorAll('input')) input.value = '';
  accountList.replaceChildren();
  post('closeAccounts');
});
stopDialog.addEventListener('close', () => {
  if (stopDialog.returnValue !== 'stop') return;
  stopping = true;
  stopTimer = setTimeout(() => {
    stopping = false;
    updateButtons();
    showToast('服务未在预期时间内停止。若由 Windows 服务托管，请检查服务恢复策略。');
  }, 20000);
  updateButtons();
  post('stop');
});
post('ready');
