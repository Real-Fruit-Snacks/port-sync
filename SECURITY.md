# Port Sync security policy

## Scope

Port Sync reads the local Proton VPN log and contacts the configured qBittorrent Web UI. The default endpoint is loopback. The installer stores the Web UI password under the current Windows account using DPAPI. Port Sync has no hosted service or telemetry.

Report unintended password disclosure, unexpected connections, installer or update problems, unsafe log handling and release integrity concerns privately.

## Reporting a Vulnerability

Keep sensitive details private. Leave identifying information, logs and attachments out of public issues and pull requests.

Open the affected repository’s **Security** tab and choose [**Report a vulnerability**](https://github.com/Real-Fruit-Snacks/port-sync/security/advisories/new) if it’s available. Otherwise, [request a private contact](https://github.com/Real-Fruit-Snacks/.github/issues/new?template=contact.yml). That request is public, so leave out the details.

Once you have a private channel, include the affected version (`port-sync.exe --version`), Windows version, reproduction steps, and expected vs. actual behavior. Keep private files, Web UI passwords, cookies, personal paths and complete VPN logs out of your report.

Expect an acknowledgement within seven days. Once the issue is confirmed, the maintainer will explain the planned fix or mitigation.
