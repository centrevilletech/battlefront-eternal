# Security Policy

Please report security vulnerabilities privately rather than opening a public
issue. Use GitHub's private vulnerability reporting on this repository (open
the **Security** tab, then select **Report a vulnerability**).

Include:

- the affected version (the version line from the bottom right of the main
  menu, or `bfeserver --version`);
- your platform and architecture (Windows, Linux or macOS; x64 or ARM64);
- a clear description of the issue, its impact and steps to reproduce it.

Please allow time for a fix to be prepared and released before publishing
details of a vulnerability.

## Scope

This repository covers the native desktop client (`bfe-client`), its
self-updater, the dedicated server (`bfeserver`), the multiplayer client and
UDP transport (`bfe-transport`, `bfe-online`), the 2005 mission script runtime
(`bfe-script`) and the game data preparation tools (`tools/`).

The dedicated server installer, master directory and relay have their own
repositories:

- [battlefront-eternal-server](https://github.com/centrevilletech/battlefront-eternal-server)
- [battlefront-eternal-master](https://github.com/centrevilletech/battlefront-eternal-master)
- [battlefront-eternal-relay](https://github.com/centrevilletech/battlefront-eternal-relay)

If you are not sure which repository is affected, report it here.
