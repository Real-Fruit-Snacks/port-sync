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
let desiredTheme = root.dataset.theme;
let changingTheme = false;

async function renderTheme() {
  if (changingTheme) return;
  changingTheme = true;
  try {
    // Keep a single reveal in flight. Rapid input only changes the destination.
    while (desiredTheme !== root.dataset.theme) {
      const next = desiredTheme;
      if (reduced.matches || !document.startViewTransition || document.hidden) {
        setTheme(next);
        break;
      }
      const rect = themeButton.getBoundingClientRect();
      const x = rect.left + rect.width / 2, y = rect.top + rect.height / 2;
      const radius = Math.ceil(Math.hypot(Math.max(x, innerWidth-x), Math.max(y, innerHeight-y)));
      const transition = document.startViewTransition(() => setTheme(next));
      try {
        await transition.ready;
        root.animate({clipPath: [0,radius].map(r => 'circle(' + r + 'px at ' + x + 'px ' + y + 'px)')},
          {duration: 440, easing: 'ease-out', pseudoElement: '::view-transition-new(root)'});
      } catch { /* A hidden page can skip the reveal. */ }
      await transition.finished;
    }
  } catch {
    setTheme(desiredTheme);
  } finally {
    changingTheme = false;
  }
}
themeButton.addEventListener('click', () => {
  desiredTheme = desiredTheme === 'dark' ? 'light' : 'dark';
  try {
    localStorage.setItem('rfs-theme', desiredTheme);
    localStorage.setItem('color-scheme', desiredTheme);
  } catch {}
  renderTheme();
});
// The light sky waits until someone reaches for the button here or in another tab, so most visits never download it.
const loadLightSky = () => { $('.sky .only-light').loading = 'eager'; };
themeButton.addEventListener('pointerenter', loadLightSky, { once: true });
themeButton.addEventListener('focus', loadLightSky, { once: true });
window.addEventListener('storage', e => {
  if (['rfs-theme', 'color-scheme'].includes(e.key) && e.newValue === 'light') loadLightSky();
});
window.addEventListener('storage', e => {
  if (['rfs-theme','color-scheme'].includes(e.key) && ['light','dark'].includes(e.newValue)) {
    desiredTheme = e.newValue;
    if (!changingTheme) setTheme(desiredTheme);
  }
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
// Size the preview using the complete set of states at the reader's text size.
const states = Object.values(stages);
const stateLabel = (selector, field) =>
  RFS.reserveLabel($(selector), ...states.map(state => state[field]));
const title = stateLabel('#state-title', 'title');
const signal = stateLabel('#result', 'result');
const line = stateLabel('#sample', 'line');
const hint = stateLabel('#hint', 'hint');
const caption = RFS.reserveLabel($('#caption'), 'Last known port');
const replayLabel = RFS.reserveLabel(replay.querySelector('span'), 'Stop replay');
let nextFrame;
let motion;

function stopReplay() {
  clearTimeout(nextFrame);
  nextFrame = undefined;
  replayLabel.textContent = 'Simulate reconnect';
}

function showStage(key) {
  const s = stages[key];
  motion?.cancel();
  options.forEach(button => button.setAttribute('aria-pressed', button.dataset.state === key));
  stage.dataset.view = key;
  $('#tray-icon').src = s.icon;
  title.textContent = s.title;
  signal.textContent = s.result;
  $('#vpn-port').textContent = s.vpn;
  $('#client-port').textContent = s.client;
  const last = key === 'attention' || key === 'waiting';
  caption.textContent = last ? 'Last known port' : 'Listening port';
  line.textContent = s.line;
  hint.textContent = s.hint;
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
  replayLabel.textContent = 'Stop replay';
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
// Size the code area with the same token styles as the visible example.
function tokens(parts, measuring = false) {
  return parts.map(([type, value]) => {
    const token = document.createElement('span');
    token.className = 'rfs-tok-' + type;
    if (measuring) token.dataset.measure = value;
    else token.textContent = value;
    return token;
  });
}
for (const [parts] of Object.values(samples)) {
  const size = document.createElement('code');
  size.setAttribute('aria-hidden', 'true');
  size.append(...tokens(parts, true));
  command.after(size);
}

const copy = $('#copy');
const blocked = '[i] Clipboard unavailable. Copy the selected command manually.';
const copyLabel = RFS.reserveLabel(copy.querySelector('span'), 'Copied');
const help = RFS.reserveLabel($('#help'), ...Object.values(samples).map(sample => sample[1]), blocked);
let instruction = samples.install[1];
const result = $('#copy-result');
const cmdButtons = document.querySelectorAll('[data-cmd]');
let copyTimer;
let request = 0;

function resetCopy() {
  clearTimeout(copyTimer);
  request++;
  copyLabel.textContent = 'Copy command';
  help.textContent = instruction;
  result.textContent = '';
}

cmdButtons.forEach(button => button.addEventListener('click', () => {
  resetCopy();
  cmdButtons.forEach(b => b.setAttribute('aria-pressed', b === button));
  const [parts, description] = samples[button.dataset.cmd];
  command.replaceChildren(...tokens(parts));
  instruction = description;
  help.textContent = instruction;
}));

copy.addEventListener('click', async () => {
  resetCopy();
  const id = request;
  try {
    await navigator.clipboard.writeText(command.textContent);
    if (id !== request) return;
    copyLabel.textContent = 'Copied';
    result.textContent = '[ok] Command copied';
    copyTimer = setTimeout(resetCopy, 2500);
  } catch {
    if (id !== request) return;
    const range = document.createRange();
    range.selectNodeContents(command);
    const selection = window.getSelection();
    selection.removeAllRanges();
    selection.addRange(range);
    help.textContent = blocked;
  }
});
})();
