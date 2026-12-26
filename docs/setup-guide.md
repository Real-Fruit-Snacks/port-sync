# Set up Port Sync on Windows

[Overview](../README.md) · [Settings and commands](USAGE.md) · [Troubleshooting](#troubleshooting)

Port Sync reads the forwarded port from the Proton VPN Windows log and sets the listening port through qBittorrent’s Web UI. It does not establish the VPN connection or test reachability from the internet. Once you bind qBittorrent to the VPN adapter, Port Sync keeps it there.

## How the protection works

Configure the VPN and the torrent client separately. The VPN handles the tunnel. The network interface setting in qBittorrent determines which adapter it uses. The Port Sync `adapter` setting decides when to run a sync and which adapter qBittorrent must stay on. If qBittorrent ends up bound to another adapter, Port Sync moves it back.

If you use a kill switch, read [Proton’s explanation of its Windows settings](https://protonvpn.com/support/advanced-kill-switch) first. An advanced kill switch can block other network activity while disconnected. Consider how you will reconnect and sign in before enabling it.

## Setup

### 1. Install the apps

Use Windows 10 or 11 x64, [Proton VPN for Windows](https://protonvpn.com/download-windows) and [qBittorrent](https://www.qbittorrent.org/download). Use the same Windows account for Port Sync and the Proton VPN client. An application for another platform may store the active port differently.

### 2. Configure the Proton VPN app

Check that your plan includes [port forwarding](https://protonvpn.com/support/port-forwarding). Open Proton VPN and check which protocol you are using. Note the Windows adapter name once connected.

### 3. Connect to a P2P server

Choose a server marked for P2P in the Proton VPN app and wait for it to connect. See [Proton’s P2P server guide](https://protonvpn.com/support/bittorrent-vpn) for the current controls.

### 4. Turn on port forwarding

Enable **Port forwarding** and apply the change. Wait for Proton VPN to show an active port. Write down this number to check your first sync. It can change after a reconnect.

### 5. Lock down qBittorrent

1. In qBittorrent, open **Tools → Options → Advanced → Network interface**. Choose the connected VPN adapter, usually `ProtonVPN` or `ProtonVPN TUN`. Recheck this after changing protocols. See [Proton’s interface instructions](https://protonvpn.com/support/bittorrent-vpn).
2. Under **Connection**, turn off random port selection and automatic UPnP/NAT-PMP mapping. Enter the incoming port displayed by Proton VPN.
3. Under **Web UI**, enable the remote control interface on `127.0.0.1`, port `8080`. Require authentication, including for local clients. Leave host header validation on.
4. The default Port Sync username is `admin`. Use a strong password and keep it private. The first Port Sync installation will supply a password for the Web UI.

The Web UI port, usually `8080`, lets Port Sync communicate with qBittorrent. The forwarded port is a separate setting for incoming peer connections. Never change the Web UI port to match the forwarded port.

### 6. Prove it works

Before starting transfers, check the selected network interface in qBittorrent and make sure the Web UI login page opens locally at `http://127.0.0.1:8080/`. Verify that the active VPN port and the incoming port agree. This confirms the settings only.

### 7. Port sync

1. Download `port-sync-3.3.1-offline.zip` and `SHA256SUMS.txt` from the [same release](https://github.com/Real-Fruit-Snacks/port-sync/releases/tag/v3.3.1).
2. Check the ZIP in PowerShell from your download folder. Compare the full hash with the line for that filename. Stop if they differ.

```powershell
Get-FileHash .\port-sync-3.3.1-offline.zip -Algorithm SHA256
```

3. Extract all files. Review `install.ps1`, open PowerShell in the extracted folder and run it as your usual Windows user.

```powershell
.\install.ps1
```

4. On first installation, setup generates a Web UI password. It prints the password and tries to copy it, without adding it to the clipboard history. Keep the console private. Save the same password in qBittorrent under **Tools → Options → Web UI**, then return to setup and press Enter. Setup then clears the password from the clipboard.
5. Click the tray icon. Confirm the forwarded and listening ports match Proton VPN’s active port. Use **Open log** to see the most recent result.

The extracted ZIP can install without downloading files. The VPN and qBittorrent remain separate prerequisites. Follow your Windows administrator’s script policy if PowerShell prevents the installer from running.

## Upgrade an existing installation

Use the newer release’s ZIP. Run its installer from the extracted folder as the same Windows user. It keeps your configuration and any readable password file. If setup cannot read the file, it saves a backup with the `.unreadable` suffix and generates a replacement. Update the Web UI password in qBittorrent if this happens.

Users upgrading from a scheduled task may see an elevation prompt to remove the old task. Review the proposed change before accepting it. For settings, one-time syncs and removal, see [Using Port Sync](USAGE.md).

## Installing port-sync by hand

For a fresh installation only, the following commands reproduce the main setup steps with a network connection. Read them first and run one block at a time. Finish setting the Web UI password before running the test. For upgrades or a PC without internet access, use the ZIP instructions above.

```powershell
# 1. Folder and an encrypted Web UI password (paste it into qBittorrent, see step 7)
$dir = "$env:LOCALAPPDATA\port-sync"
if (Test-Path -LiteralPath $dir) { throw "Port Sync already has local data. Use the upgrade instructions." }
New-Item -ItemType Directory -Path $dir -ErrorAction Stop | Out-Null
$bytes = New-Object byte[] 12
[Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
$pw = -join ($bytes | ForEach-Object { $_.ToString('x2') })
ConvertTo-SecureString $pw -AsPlainText -Force | ConvertFrom-SecureString | Set-Content "$dir\qbit-pass.txt"
"Web UI password: $pw"
```

```powershell
# 2. The program, checked against the release's SHA256SUMS.txt
$rel = 'https://github.com/Real-Fruit-Snacks/port-sync/releases/latest/download'
Invoke-WebRequest "$rel/port-sync.exe" -OutFile "$dir\port-sync.exe"
Invoke-WebRequest "$rel/SHA256SUMS.txt" -OutFile "$dir\SHA256SUMS.txt"
$want = ((Select-String -Path "$dir\SHA256SUMS.txt" -Pattern 'port-sync\.exe$').Line -split '\s+')[0]
if ((Get-FileHash "$dir\port-sync.exe").Hash -ne $want) { throw 'checksum mismatch' }
```

```powershell
# 3. One test run (VPN connected, port forwarding on, qBittorrent open)
& "$dir\port-sync.exe" --once | Write-Output
```

```powershell
# 4. Start it at sign-in, from your own Run key (no admin rights), and start it now
Set-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'port-sync' -Value "`"$dir\port-sync.exe`" --autostart"
Start-Process "$dir\port-sync.exe"
```

## Manual fallback

Quit Port Sync from its tray menu. Compare the active port in Proton VPN with **Tools → Options → Connection** in qBittorrent. Enter the current incoming port manually and recheck it after reconnecting.

## Optional qBittorrent settings

Use the normal Connection and Speed settings for your network. Keep the listening port stable across restarts. Port Sync changes `listen_port` and disables `random_port` and `upnp` when the port differs. It also binds qBittorrent back to `adapter` when it is bound to another adapter. It does not set sharing ratios, speed limits or transfer schedules.

## Troubleshooting

| Symptom | Check |
| --- | --- |
| Waiting for VPN | Confirm the active Windows adapter name matches `adapter` in Port Sync |
| Waiting for a port | Confirm Proton shows a port on the P2P connection. Check `protonLogs` if it does |
| Web UI offline | Start qBittorrent and confirm the local address, port and Web UI setting |
| HTTPS problem | Check that `qbitUrl` matches the name on the Web UI's certificate and that Windows trusts it. `sync.log` gives the reason |
| Login rejected | Verify the username and password, then click **Sync now**. Port Sync tries again by itself only twice, so that qBittorrent doesn't ban your PC |
| Connection changed after switching protocols | Recheck both the qBittorrent interface and the Port Sync adapter name |
| Ports match but transfers are stalled | Check network routing, the VPN, qBittorrent and peer availability separately |

## Quick reference

Click the tray icon to see status. Use **Sync now** for an immediate check or **Edit settings** to change the defaults. Right-click the icon for startup options and **Quit**. [Command reference and log messages](USAGE.md)

## Sources

[Proton VPN port forwarding](https://protonvpn.com/support/port-forwarding) · [Proton VPN P2P and adapter binding](https://protonvpn.com/support/bittorrent-vpn) · [Project releases](https://github.com/Real-Fruit-Snacks/port-sync/releases)
