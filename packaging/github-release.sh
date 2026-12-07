#!/usr/bin/env bash
set -euo pipefail

source "$(dirname -- "${BASH_SOURCE[0]}")/common.sh"
cd -- "$package_source"

repo=arnaudsm/Relecture
mkdir -p .build
exec 8>.build/deploy.lock
flock -n 8 || package_error "A Relecture release is already running."

version=$(python3 packaging/release-version.py next)
printf 'Release %s to GitHub [y/n] ' "$version"
if ! read -r answer || [[ $answer != [yY] ]]; then
    printf 'Release cancelled.\n'
    exit 0
fi

[[ $(git branch --show-current) == main ]] || package_error "Release from main."
[[ -z $(git status --porcelain) ]] || package_error "Commit your changes before releasing."
origin=$(git config --get remote.origin.url)
[[ ${origin%.git} == "https://github.com/$repo" ]] || package_error "Origin must be https://github.com/$repo."
[[ $(gh api "repos/$repo" --jq .permissions.push) == true ]] || package_error "GitHub push access is required."

tag="v$version"
release_files=(Cargo.toml Cargo.lock assets/at.arnaud.Relecture.metainfo.xml web/index.html)
head=$(git rev-parse HEAD)
# A failed local build must leave the checkout ready to retry.
trap 'if [[ $(git rev-parse HEAD) == "$head" ]]; then git restore --source="$head" --staged --worktree -- "${release_files[@]}"; fi' EXIT

env -u RELECTURE_RELEASE_VERSION ./packaging/release.sh "$@"
linux="Relecture-$version-x86_64.flatpak"
windows="Relecture-$version-Setup-x64.exe"
python3 packaging/release-version.py landing web/build "$linux" "$windows" \
    "https://github.com/$repo/releases/download/$tag/"

git commit -m "Release $version" -- "${release_files[@]}"
git tag "$tag"
git push --atomic origin HEAD:refs/heads/main "refs/tags/$tag"
gh release create "$tag" "web/build/$linux" "web/build/$windows" \
    --repo "$repo" --verify-tag --latest --title "Relecture $version" --generate-notes

rsync --archive --mkpath --itemize-changes --rsh='ssh -o BatchMode=yes -o ConnectTimeout=15' \
    web/index.html web/Relecture-social-preview.png nas4:docker_v4/pages/relecture/
printf 'Published Relecture %s on GitHub and updated the website.\n' "$version"
