# port-sync

Sync qBittorrent’s listening port with Proton VPN

<picture>
  <source media="(prefers-reduced-motion: reduce) and (prefers-color-scheme: light)" srcset="docs/assets/cover-light.png">
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/assets/cover-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/cover-light.svg">
  <img src="docs/assets/cover-dark.svg" width="100%" alt="Port Sync. Blue and orange arrows circle a striped lighthouse on a rocky point at sunset.">
</picture>

[Download for Windows](https://github.com/Real-Fruit-Snacks/port-sync/releases/download/v3.3.1/port-sync-3.3.1-offline.zip) · [Try a reconnect](https://real-fruit-snacks.github.io/port-sync/#how) · [All releases](https://github.com/Real-Fruit-Snacks/port-sync/releases)

## Set up Port Sync

Use Windows 10 or 11 x64, Proton VPN with port forwarding and qBittorrent with its local Web UI enabled.

1. Follow the [setup guide](docs/setup-guide.md) to bind qBittorrent to the VPN adapter.
2. Check the Windows ZIP against the release checksums and extract it.
3. Open PowerShell in the extracted folder and run the installer.

```powershell
.\install.ps1
```

Use your usual Windows account. On the first run, enter the generated password in qBittorrent’s Web UI settings.

## Check the connection

- Click the tray icon to see both port numbers and the last check time.
- Choose **Sync now** to check a reconnect or **Copy port** to copy the forwarded port.
- Right-click the icon to change startup behavior or quit.
- Close the status window to leave the app running in the tray.

When Port Sync changes the port, it also turns off random ports and UPnP/NAT-PMP in qBittorrent.
If qBittorrent ends up bound to another adapter, Port Sync moves it back to the VPN adapter.
Turn on **AI access** to let an AI app check and manage torrents through MCP; see [usage](docs/USAGE.md#ai-access-mcp).
It uses a local connection by default and collects no telemetry.

## Documentation

- [Windows setup and upgrades](docs/setup-guide.md)
- [Settings, commands and troubleshooting](docs/USAGE.md)
- [Release notes](CHANGELOG.md) · [Report an issue](https://github.com/Real-Fruit-Snacks/port-sync/issues) · [Security](SECURITY.md)

## License

[MIT](LICENSE). Port Sync is independent of Proton AG and the qBittorrent project.
