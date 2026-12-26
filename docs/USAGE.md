# Using Port Sync

[Windows setup](setup-guide.md) · [Project page](https://real-fruit-snacks.github.io/port-sync/) · [Release notes](../CHANGELOG.md)

## Install & Upgrade

Run `.\install.ps1` from the extracted offline package as your usual Windows user. It installs the app under `%LOCALAPPDATA%\port-sync`. Running a newer installer replaces the app and keeps the settings and readable password file. If you are moving from the old scheduled task, Windows may ask for permission to remove that task.

## Day to day

Click the tray icon or launch Port Sync again to see the two ports. A dash means no reading is available. A value marked **Last known port** comes from an earlier check. A match describes the port settings. It does not test incoming connections or the route used by your traffic.

| Tray icon | Meaning | Next step |
| --- | --- | --- |
| Two arrows | The ports matched at the last check | Copy the forwarded port or close the window |
| Arrow and pause bars | Waiting for the adapter, a forwarded port or the Web UI | Check the message in the window |
| Exclamation mark | A setting or request needs attention | Open the log for the full message |

**Sync now** checks the current port without waiting for the next scheduled check. It also tries a [refused login](#after-a-refused-login) again at once. **Copy port** becomes available when Proton VPN has a forwarded port. **Open Web UI** launches the configured address in your browser. **Edit settings** and **Open log** use Notepad.

**VPN adapter** shows the adapter Port Sync waits for and keeps qBittorrent on. Click it, or press Enter on it, to pick from the connected adapters. A pick is saved to `config.json` and checked straight away, and qBittorrent is bound to the new adapter even if it was set to **Any interface**. If qBittorrent is closed or does not take the adapter, Port Sync tries again at each check until it does. **No adapter** turns off both the wait and the binding check. When the tray was started with `--adapter`, that option still applies and the log says so.

The status window starts in dark mode. The theme switch applies until you quit. Windows contrast themes take priority. Use Tab and Shift+Tab to move between actions, then Enter or Space to activate one. Escape or the close button hides the window. Right-click the icon for **Start at sign-in** or **Quit**.

## What it writes to `sync.log`

For example, a reconnect can change the port from 49160 to 48213.

```text
2026-12-14 14:32:08 [port-sync] listening port updated: 49160 -> 48213
```

On a mismatch, Port Sync requests the new `listen_port` with `random_port` and `upnp` set to `false`. It reads the port back before reporting success. A matching port requires no write.

The same check confirms that qBittorrent is still bound to the `adapter` you configured. qBittorrent saves the adapter as a Windows number, not a name. When another tunnel comes up first, such as NetBird, Windows can give that number to it, and qBittorrent follows the number. Port Sync binds qBittorrent to `adapter` again and reads it back. When qBittorrent is set to **Any interface**, Port Sync leaves it alone, unless you have just picked an adapter in the status window.

```text
2026-12-20 14:33:02 [port-sync] network interface fixed: wt0 -> ProtonVPN
```

| Log text | What to check |
| --- | --- |
| `listening port already correct` | The ports match |
| `VPN adapter … is not up` | Connect Proton VPN and confirm the configured adapter |
| `no forwarded port in the Proton VPN log yet` | Check port forwarding and the log folder |
| `qBittorrent Web UI not reachable` | Open qBittorrent and check its Web UI address |
| `Web UI secure connection failed` | Fix the reason it gives: a certificate Windows doesn't trust, one made for another address, one that has expired, or a Web UI without HTTPS |
| `qbitUrl is not a valid address`, `redirects to …` or `answered …` | Correct `qbitUrl`. Write it in full, such as `http://127.0.0.1:8080`, and if the Web UI redirects, use the address it leads to |
| `Web UI login rejected` | Check `qbitUser` and the password, then click **Sync now**. The line says when the next try is, or that Port Sync [waits for you](#after-a-refused-login) |
| `failed to set port` | Compare the port reported by qBittorrent with Proton VPN and check for other tools changing it |
| `network interface fixed` | qBittorrent was bound to another adapter. Port Sync moved it back to `adapter` |
| `failed to set network interface` | In qBittorrent, choose the VPN adapter under **Tools → Options → Advanced → Network interface** |
| `binding not checked` | Check that `adapter` matches a name in qBittorrent's **Network interface** list |
| `mcp: …` | An AI app changed something through [AI access](#ai-access-mcp). Turn AI access off to stop it |
| `AI access turned on` or `off` | The switch in the status window or the tray menu changed |

Repeated waiting messages are suppressed. The app rotates the log to `sync.log.1` once the active file exceeds 1 MB. Remove usernames, paths and network details before sharing an excerpt.

### After a refused login

qBittorrent bans an address after five failed logins unless you changed that number, and only a good login, a restart of qBittorrent or the end of the ban clears its count. So Port Sync tries a refused login again by itself after 2 minutes and once more after another 10, then waits for you. AI apps follow the same wait, so together they stay below the limit.

These try the login at once:

- **Sync now**, starting Port Sync yourself, or `--once`
- a new `qbitUrl`, `qbitUser` or password file

If you only changed the password in qBittorrent, click **Sync now**. If the address is banned already, quit and reopen qBittorrent to end the ban, then click **Sync now**. Port Sync also checks every 30 minutes whether the ban is over.

## Commands

The Windows executable runs without a console. Piping to `Write-Output` lets PowerShell wait and display the result.

```powershell
$app = "$env:LOCALAPPDATA\port-sync\port-sync.exe"
& $app --version | Write-Output
& $app --once | Write-Output
Get-Content "$env:LOCALAPPDATA\port-sync\sync.log" -Wait -Tail 20
```

Press Ctrl+C to stop watching the log. A one-time sync exits with `0` for a match or successful update, `1` for waiting or failed, and `2` for invalid arguments. `--help` lists options. `--quit` stops the tray app without uninstalling it. `--mcp` is for AI apps; see the next section.

## AI access (MCP)

Port Sync can let an AI app such as Claude Code or Claude Desktop look at qBittorrent and do everyday management through MCP. It is off until you turn it on. Click **AI access: Off** in the status window, or choose **AI access** in the tray menu. Turning it off refuses the next tool call at once, without restarting the AI app. The copy button next to the switch stays disabled until you turn on AI access. Then it copies a setup prompt you can paste into your AI app.

The AI app starts `port-sync.exe --mcp` itself and talks to it over a pipe. Nothing listens on a network port. For each call, Port Sync logs in to qBittorrent with its saved password and logs out again, so the AI never sees the password.

Add it to Claude Code for every folder:

```powershell
claude mcp add --scope user port-sync -- "$env:LOCALAPPDATA\port-sync\port-sync.exe" --mcp
```

For Claude Desktop, open **Settings → Developer → Edit Config** and add this to `claude_desktop_config.json`, with your Windows user name:

```json
{
  "mcpServers": {
    "port-sync": {
      "command": "C:\\Users\\<you>\\AppData\\Local\\port-sync\\port-sync.exe",
      "args": ["--mcp"]
    }
  }
}
```

| Tool | What it does |
| --- | --- |
| `status` | The forwarded port, the listening port, the adapter qBittorrent is bound to, its connection, DHT nodes and speeds |
| `list_torrents` | Torrents, newest first, up to 200, with an optional state filter |
| `torrent_details` | One torrent's save path, trackers and their messages, files and peer counts |
| `list_folders` | The folders a download can go to, whether each is there, and the folders directly inside each |
| `search` | Searches with the search plugins turned on in qBittorrent and lists up to 30 results, most seeders first, each with a number |
| `add_torrent` | Adds a magnet, http or https link, or a search result by its number, to qBittorrent's default folder or to a `folder` you allow |
| `pause`, `resume`, `recheck`, `reannounce` | Act on torrents by hash, or on all of them |

No tool removes torrents, deletes files or changes settings. Each change is logged to `sync.log` on a line that starts with `mcp:`, such as `mcp: paused Big Buck Bunny`. An added link is logged by its name or its host, never in full, because a link can hold a tracker passkey. For the same reason, `torrent_details` shows each tracker's address without its path, and cuts tracker messages and comments to one line without links. The names of torrents and files lose links and invisible characters too, so they can differ from what qBittorrent shows. Once qBittorrent refuses the login, AI apps [wait like the tray does](#after-a-refused-login), so they don't add to the failed logins that get an address banned.

The AI can save a download into qBittorrent's default folder, into a folder listed in `downloadFolders` in `config.json`, or into a folder inside one of those, which qBittorrent makes when needed. Any other folder is refused, so text in a torrent's name can't steer a download somewhere harmful, such as the Startup folder. Windows' system and app folders, such as `C:\Windows`, Program Files and AppData, are refused even inside an allowed folder. To let it use folders on another drive, add them:

```json
{
  "downloadFolders": ["E:\\Movies", "E:\\TV"]
}
```

A link can also point to this PC or another device on your network, such as `http://127.0.0.1:9117/…`, because indexers like Jackett and Prowlarr give out links like that. qBittorrent opens the link, not Port Sync, and the AI only learns whether qBittorrent took it. It does mean that an AI app misled by something it read could make qBittorrent send a request to a device at home. To check each link first, let your AI app ask before it uses `add_torrent`.

`search` uses the search plugins you have turned on in qBittorrent's **Search** tab, which needs Python. The AI can't add, remove or change plugins. A search runs for up to 30 seconds. The AI sees each result's name, size, seeders, leechers, site and date, but not its download link: Jackett links hold its API key, and private trackers put your passkey in theirs. The AI adds a result by its number, and Port Sync passes the link to qBittorrent. Searches aren't logged. The plugins search over Windows' usual connection, not through qBittorrent's adapter binding, as when you search in qBittorrent yourself. Some plugins give a page on their site instead of a torrent link: qBittorrent 5.2 and later fetch the torrent through the plugin, and older versions may not load it, in which case add it from qBittorrent's Search tab.

## Settings

Use **Edit settings** and save `config.json`, or pick the adapter in the status window. The worker checks for changes on the next cycle. You only need the settings that differ from the defaults. Command-line options take precedence over the file.

| Setting | Default | Purpose |
| --- | --- | --- |
| `qbitUrl` | `http://127.0.0.1:8080` | Web UI address. For qBittorrent on another device, turn on HTTPS there and use an `https://` address: over `http://` the password crosses the network unencrypted, and `sync.log` warns about it |
| `qbitUser` | `admin` | Web UI username |
| `protonLogs` | `%LOCALAPPDATA%\Proton\Proton VPN\Logs` | Folder containing `client-logs.txt` |
| `adapter` | `ProtonVPN` | The VPN adapter. Port Sync waits for it before reading the log and keeps qBittorrent bound to it. `""` turns off both |
| `intervalSec` | `15` | Seconds between VPN log checks |
| `recheckSec` | `60` | Seconds between Web UI checks when the forwarded port stays the same |
| `notifications` | `true` | Automatic notifications for changes and problems |
| `mcp` | `false` | [AI access](#ai-access-mcp) for `port-sync --mcp`. The status window and the tray menu switch it |
| `downloadFolders` | `[]` | Folders the AI may save downloads into, besides qBittorrent's default folder, such as `["E:\\Movies", "E:\\TV"]`. See [AI access](#ai-access-mcp) |

For example, if Windows lists your VPN adapter as `ProtonVPN TUN`, set its exact name.

```json
{
  "adapter": "ProtonVPN TUN"
}
```

Keep the password out of this JSON file. Setup stores it separately in `qbit-pass.txt` using Windows account encryption. Back up your settings before removing the app.

## Uninstall

Run this from the extracted ZIP folder if you want to remove Port Sync, including its local settings, password file and logs.

```powershell
.\install.ps1 -Uninstall
```

Review the listed folders. Press Enter to cancel or type `REMOVE` to confirm. For an unattended uninstall, `-Uninstall -NoPrompt` skips confirmation and deletes the same data.

Removal also clears the sign-in entry, Start menu shortcut and any old installation folder the installer recognizes. qBittorrent keeps its last port and Web UI settings.

## Tested on

Windows CI builds the tray app, checks its status window and tests the installer with Windows PowerShell 5.1 and PowerShell 7. Linux CI exercises the sync logic with a local qBittorrent Web UI. Tests use simulated Proton VPN logs. The offline developer kit uses a stand-in Web UI.

## Known issues

- Proton VPN’s `Port pair` log format can change. If the forwarded port stops appearing, check the app’s active port, log path and recent reconnects.
- qBittorrent must be running to accept an update. Open it and select **Sync now** to check again.
- The Windows password file belongs to the account that created it. Use the same Windows account when upgrading.
- Simulated tests do not establish compatibility with every Proton VPN log version or every qBittorrent 5.x release.

[Back to the overview](../README.md)
