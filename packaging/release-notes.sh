#!/usr/bin/env bash
# Prints release notes for HEAD. Usage: release-notes.sh <nightly|release> [previous_nightly_commit]
# Env: MACOS_SIGNED, WINDOWS_SIGNED ("true" when that platform's artifacts are signed).
set -euo pipefail
kind="${1:?usage: release-notes.sh <nightly|release> [previous_commit]}"
previous="${2:-}"
max_commits=100

if [[ "$kind" == nightly ]]; then
    printf 'Rolling build of `main` at %s. Not a stable release; it is replaced on every push.\n\n' "$(git rev-parse --short HEAD)"
    if [[ -n "$previous" ]] && git merge-base --is-ancestor "$previous" HEAD 2>/dev/null; then
        printf '## Changes since the previous nightly (%s)\n\n' "$(git rev-parse --short "$previous")"
        range="$previous..HEAD" limit=$((max_commits + 1))
    else
        printf '## Recent changes\n\n'
        range=HEAD limit=20
    fi
    count=0
    while IFS= read -r line; do
        count=$((count + 1))
        if [[ $count -gt $max_commits ]]; then printf -- '- ...and more\n'; break; fi
        printf -- '- %s\n' "$line"
    done < <(git log --no-merges --max-count="$limit" --format='%h %s' "$range")
    [[ $count -gt 0 ]] || printf 'No new commits.\n'
    printf '\n'
fi

printf '## Installing\n\n'
printf 'First launch asks you to accept the Minecraft EULA, then downloads Mojang'"'"'s public sample resource pack and converts it locally; the installers themselves contain no Mojang assets.\n\n'
printf -- '- Linux: choose the x86_64 or Raspberry Pi Linux (64-bit ARM) AppImage, mark it executable with `chmod +x`, then run it.\n'
if [[ "${MACOS_SIGNED:-}" != true ]]; then
    printf -- '- macOS (unsigned build): drag Cinnabar to Applications, then run `xattr -dr com.apple.quarantine /Applications/Cinnabar.app` once (System Settings → Privacy & Security → Open Anyway also works, but setup helpers may then be blocked). Use the arm64 DMG on Apple silicon and x86_64 on Intel.\n'
else
    printf -- '- macOS: open the DMG for your Mac (arm64 for Apple silicon, x86_64 for Intel) and drag Cinnabar to Applications.\n'
fi
if [[ "${WINDOWS_SIGNED:-}" != true ]]; then
    printf -- '- Windows (unsigned build): run `Cinnabar-x64-setup.exe`; if SmartScreen warns, choose More info → Run anyway.\n'
else
    printf -- '- Windows: run `Cinnabar-x64-setup.exe`.\n'
fi
printf -- '- Android (experimental): download the arm64-v8a APK and open it on an Android 8+ device with Vulkan or compatible OpenGL ES 3.2 drivers. Allow installation from that download source when prompted. Uninstall earlier CI test builds first (this clears app data); release APKs can update earlier release APKs.\n'
printf -- '- iOS (experimental): download `Cinnabar-arm64-unsigned.ipa` on an iPhone or iPad with iOS 17+, or on a computer, and sideload it with iloader, Sideloadly, AltStore or SideStore. The first launch asks you to accept the Minecraft EULA, then prepares the assets on the device.\n'
printf '\nVerify downloads against `SHA256SUMS.txt`.\n'
