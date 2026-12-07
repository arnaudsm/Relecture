# Relecture
Multilingual proofreading for Linux and Windows

![Relecture showing spelling and grammar suggestions](assets/screenshot.png)

- 100% local and built in Rust
- LibreOffice and OnlyOffice integrations
- Uses Relecture-V1-2B, our mini local LLM based on Qwen3.5

## Build and deploy

```sh
make build-win       # Windows x64
make build-linux     # Linux Flatpak x86_64
make build           # Both platforms
make release         # Build and publish a GitHub release from this machine
```

Run `make release` from a clean `main` checkout with GitHub CLI authentication, both build toolchains and SSH access to NAS4. Confirm the proposed version to build both installers, commit and tag the release, upload the installers to GitHub, and update the website's download links.

## Licence

Relecture is licensed under the [GNU Affero General Public License v3.0 only](LICENSE).
Models and dependencies are covered by the [third-party notices](THIRD_PARTY_NOTICES.txt).
