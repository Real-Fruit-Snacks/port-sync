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

**Sync now** checks the current port without waiting for the next scheduled check. A rejected login still has a retry delay. **Copy port** becomes available when Proton VPN has a forwarded port. **Open Web UI** launches the configured address in your browser. **Edit settings** and **Open log** use Notepad.

The status window starts in dark mode. The theme switch applies until you quit. Windows contrast themes take priority. Use Tab and Shift+Tab to move between actions, then Enter or Space to activate one. Escape or the close button hides the window. Right-click the icon for **Start at sign-in** or **Quit**.

## What it writes to `sync.log`

For example, a reconnect can change the port from 49160 to 48213.

```text
2026-12-14 14:32:08 [port-sync] listening port updated: 49160 -> 48213
```

On a mismatch, Port Sync requests the new `listen_port` with `random_port` and `upnp` set to `false`. It reads the port back before reporting success. A matching port requires no write.

| Log text | What to check |
| --- | --- |
| `listening port already correct` | The ports match |
| `VPN adapter … is not up` | Connect Proton VPN and confirm the configured adapter |
| `no forwarded port in the Proton VPN log yet` | Check port forwarding and the log folder |
| `qBittorrent Web UI not reachable` | Open qBittorrent and check its Web UI address |
| `Web UI login rejected` | Check the username and password. Port Sync waits for the saved password file to change or 30 minutes to pass |
| `failed to set port` | Compare the port reported by qBittorrent with Proton VPN and check for other tools changing it |

Repeated waiting messages are suppressed. The app rotates the log to `sync.log.1` once the active file exceeds 1 MB. Remove usernames, paths and network details before sharing an excerpt.

## Commands

The Windows executable runs without a console. Piping to `Write-Output` lets PowerShell wait and display the result.

```powershell
$app = "$env:LOCALAPPDATA\port-sync\port-sync.exe"
& $app --version | Write-Output
& $app --once | Write-Output
Get-Content "$env:LOCALAPPDATA\port-sync\sync.log" -Wait -Tail 20
```

Press Ctrl+C to stop watching the log. A one-time sync exits with `0` for a match or successful update, `1` for waiting or failed, and `2` for invalid arguments. `--help` lists options. `--quit` stops the tray app without uninstalling it.

## Settings

Use **Edit settings** and save `config.json`. The worker checks for changes on the next cycle. You only need the settings that differ from the defaults. Command-line options take precedence over the file.

| Setting | Default | Purpose |
| --- | --- | --- |
| `qbitUrl` | `http://127.0.0.1:8080` | Local Web UI address |
| `qbitUser` | `admin` | Web UI username |
| `protonLogs` | `%LOCALAPPDATA%\Proton\Proton VPN\Logs` | Folder containing `client-logs.txt` |
| `adapter` | `ProtonVPN` | Windows adapter to check before reading the log |
| `intervalSec` | `15` | Seconds between VPN log checks |
| `recheckSec` | `60` | Seconds between Web UI checks when the forwarded port stays the same |
| `notifications` | `true` | Automatic notifications for changes and problems |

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
