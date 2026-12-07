# <img src="assets/at.arnaud.Relecture.svg" alt="" width="32" height="32" align="absmiddle"> Relecture - Multilingual Proofreader

![Relecture showing spelling and grammar suggestions](assets/screenshot.png)

- 100% local and built in Rust
- Linux and Windows Support
- LibreOffice and OnlyOffice integrations
- Uses Relecture-V1-2B, our mini local LLM based on Qwen3.5 (Blog post coming soon)

## Build and deploy

```sh
make build-win       # Windows x64
make build-linux     # Linux Flatpak and Ubuntu 24.04+ .deb, x86_64
make build           # All installers in out/
make release         # Build and publish a GitHub release from this machine
```

## Licence

Relecture is licensed under the [GNU Affero General Public License v3.0 only](LICENSE).
Models and dependencies are covered by the [third-party notices](THIRD_PARTY_NOTICES.txt).
