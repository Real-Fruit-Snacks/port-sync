(() => {
'use strict';

const $ = selector => document.querySelector(selector);
const root = document.documentElement;
const themeButton = $('#theme');
const reduced = matchMedia('(prefers-reduced-motion: reduce)');

function setTheme(name) {
  root.dataset.theme = name;
  $('[name=color-scheme]').content = name;
  $('[name=theme-color]').content = name === 'light' ? '#F5F7F9' : '#050507';
  themeButton.ariaLabel = themeButton.title = name === 'light' ? 'Use dark theme' : 'Use light theme';

}
themeButton.addEventListener('click', async () => {
  const next = root.dataset.theme === 'dark' ? 'light' : 'dark';
  try {
    localStorage.setItem('rfs-theme', next);
    localStorage.setItem('color-scheme', next);
  } catch {}
  if (reduced.matches || !document.startViewTransition) return setTheme(next);
  const rect = themeButton.getBoundingClientRect();
  const x = rect.left + rect.width / 2, y = rect.top + rect.height / 2;
  const radius = Math.ceil(Math.hypot(Math.max(x, innerWidth-x), Math.max(y, innerHeight-y)));
  const transition = document.startViewTransition(() => setTheme(next));
  try {
    await transition.ready;
    root.animate({clipPath: [0,radius].map(r => `circle(${r}px at ${x}px ${y}px)`)},
      {duration: 440, easing: 'ease-out', pseudoElement: '::view-transition-new(root)'});
  } catch { /* A second click can supersede the transition. */ }
});
window.addEventListener('storage', e => {
  if (['rfs-theme','color-scheme'].includes(e.key) && ['light','dark'].includes(e.newValue)
      && root.dataset.theme !== e.newValue) setTheme(e.newValue);
});
setTheme(root.dataset.theme);

// Only sample data is used here. The preview has no access to either application.
const stages = {
  sync: {
    title: 'In sync', result: '[ok] CONNECTED', icon: 'icon.svg', vpn: '49218', client: '49218',
    hint: $('#hint').textContent, line: $('#sample').textContent
  },
  waiting: {
    title: 'Waiting for VPN', result: '[i] WAITING', icon: 'assets/waiting.svg', vpn: '—', client: '49218',
    hint: 'Connect Proton VPN and check that forwarding is on. The number under qBittorrent is the last one Port Sync read.',
    line: "[port-sync] VPN adapter 'ProtonVPN' is not up - waiting"
  },
  changed: {
    title: 'Port updated', result: '[ok] CONNECTED', icon: 'icon.svg', vpn: '53407', client: '53407',
    hint: 'The VPN reassigned port 49218 to 53407. Port Sync updated qBittorrent, then read the listening port back to verify it.',
    line: '[port-sync] listening port updated: 49218 -> 53407'
  },
  attention: {
    title: 'Login rejected', result: '[x] CHECK SETTINGS', icon: 'assets/attention.svg', vpn: '53407', client: '49218',
    hint: 'Check the Web UI login. The last known listening port stays visible while Port Sync waits before retrying.',
    line: '[port-sync] Web UI login rejected …'
  }
};
const stage = $('#stage');
const replay = $('#replay');
const options = document.querySelectorAll('[data-state]');
let nextFrame;
let motion;

function stopReplay() {
  clearTimeout(nextFrame);
  nextFrame = undefined;
  replay.querySelector('span').textContent = 'Simulate reconnect';
}

function showStage(key) {
  const s = stages[key];
  motion?.cancel();
  options.forEach(button => button.setAttribute('aria-pressed', button.dataset.state === key));
  stage.dataset.view = key;
  $('#tray-icon').src = s.icon;
  $('#state-title').textContent = s.title;
  $('#result').textContent = s.result;
  $('#vpn-port').textContent = s.vpn;
  $('#client-port').textContent = s.client;
  const last = key === 'attention' || key === 'waiting';
  $('#caption').textContent = last ? 'Last known port' : 'Listening port';
  $('#sample').textContent = s.line;
  $('#hint').textContent = s.hint;
  $('#announcement').textContent = s.title + '. ' + s.hint;
  if (!reduced.matches && key === 'changed') {
    motion = $('#client-port').animate([
      { transform: 'translateY(-.2rem)', opacity: .65 },
      { transform: 'none', opacity: 1 }
    ], { duration: 340, easing: 'cubic-bezier(.16,1,.3,1)' });
  }
}

options.forEach(button => button.addEventListener('click', () => {
  stopReplay();
  showStage(button.dataset.state);
}));
replay.addEventListener('click', () => {
  if (nextFrame !== undefined) {
    stopReplay();
    return;
  }
  if (reduced.matches) return showStage('changed');
  showStage('waiting');
  replay.querySelector('span').textContent = 'Stop replay';
  nextFrame = setTimeout(() => {
    stopReplay();
    showStage('changed');
  }, 2000);
});
reduced.addEventListener('change', () => {
  if (!reduced.matches) return;
  motion?.cancel();
  if (nextFrame !== undefined) {
    stopReplay();
    showStage('changed');
  }
});

const executable = '"$env:LOCALAPPDATA\\port-sync\\port-sync.exe"';
const run = flag => [['op', '& '], ['str', executable], ['kw', ' --' + flag], ['op', ' | '], ['fn', 'Write-Output']];
const samples = {
  install: [[['fn', '.\\install.ps1']], $('#help').textContent],
  once: [run('once'), 'Check the current ports once. Exit 0 means they match. Exit 1 means Port Sync is waiting or needs attention.'],
  log: [[['fn', 'Get-Content '], ['str', '"$env:LOCALAPPDATA\\port-sync\\sync.log"'], ['kw', ' -Wait -Tail '], ['num', '20']],
    'Show the last 20 entries and wait for new ones. Press Ctrl+C to stop watching.'],
  version: [run('version'), 'Print the installed version without starting another tray session.'],
  quit: [run('quit'), 'Stop the tray app. To restart it, search for port-sync in the Start menu.']
};
const command = $('#command');
const copy = $('#copy');
const result = $('#copy-result');
const cmdButtons = document.querySelectorAll('[data-cmd]');
let copyTimer;
let request = 0;

function resetCopy() {
  clearTimeout(copyTimer);
  request++;
  copy.querySelector('span').textContent = 'Copy command';
  result.classList.remove('visually-hidden');
  result.textContent = '';
}

cmdButtons.forEach(button => button.addEventListener('click', () => {
  resetCopy();
  cmdButtons.forEach(b => b.setAttribute('aria-pressed', b === button));
  const [parts, hint] = samples[button.dataset.cmd];
  command.replaceChildren(...parts.map(([type, value]) => {
    const token = document.createElement('span');
    token.className = 'rfs-tok-' + type;
    token.textContent = value;
    return token;
  }));
  $('#help').textContent = hint;
}));

copy.addEventListener('click', async () => {
  resetCopy();
  const id = request;
  try {
    await navigator.clipboard.writeText(command.textContent);
    if (id !== request) return;
    copy.querySelector('span').textContent = 'Copied';
    result.classList.add('visually-hidden');
    result.textContent = '[ok] Command copied';
    copyTimer = setTimeout(resetCopy, 2500);
  } catch {
    if (id !== request) return;
    const range = document.createRange();
    range.selectNodeContents(command);
    const selection = window.getSelection();
    selection.removeAllRanges();
    selection.addRange(range);
    result.textContent = '[i] Clipboard unavailable. Copy the selected command manually.';
  }
});
})();
