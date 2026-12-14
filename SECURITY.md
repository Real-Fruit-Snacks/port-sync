# Port Sync security policy

## Scope

Port Sync reads the local Proton VPN log and contacts the configured qBittorrent Web UI. The default endpoint is loopback. The installer stores the Web UI password under the current Windows account using DPAPI. Port Sync has no hosted service or telemetry.

Report unintended password disclosure, unexpected connections, installer or update problems, unsafe log handling and release integrity concerns privately.

## Reporting a Vulnerability

Please do **not** open a public GitHub issue for an undisclosed vulnerability.

1. Use **GitHub Private Vulnerability Reporting** under this repository's **Security** tab (`Security -> Advisories -> Report a vulnerability`).
2. Include the affected version (`port-sync.exe --version`), Windows version, reproduction steps, and expected vs. actual behavior.

Keep private files, Web UI passwords, cookies, personal paths and complete VPN logs out of your report.

You will receive an acknowledgement within 7 days and a plain-language fix or mitigation plan once reproduced.
