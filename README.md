# <img src="assets/at.arnaud.Relecture.svg" alt="" width="32" height="32" align="absmiddle"> Relecture - Multilingual Proofreader

<p align="center"><img src="assets/screenshot.png" width="660" alt="Relecture suggests grammar corrections in English and Spanish"></p>

- 100% local and built in Rust
- Linux and Windows Support
- LibreOffice and OnlyOffice integrations
- Uses Relecture-V1-2B, our mini local LLM based on Qwen3.5 (Blog post coming soon)

Since the popular proofreading apps are moving to the cloud, turning into keyloggers, and getting more expensive, I decided to build my own on-device alternative.

The app is written in Rust with libadwaita (underrated design system imo) to keep it as lightweight as possible. The LLM runs in under 1.7 GB of RAM with llama.cpp, and tries to use hardware acceleration by default to keep battery life decent. It also caches results aggressively at the sentence level to stay fast on large documents.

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
