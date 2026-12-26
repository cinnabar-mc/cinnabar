#!/usr/bin/env bash
# Fails when the built site holds anything but the editor's own files, so no
# pack content (Mojang or otherwise) can ship. Usage: check-site.sh SITE_DIR
set -euo pipefail
site="$1"
here="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
expected="$(
    printf '%s\n' .nojekyll pkg/jsonui_editor.js pkg/jsonui_editor_bg.wasm \
        pkg/jsonui_editor.d.ts pkg/jsonui_editor_bg.wasm.d.ts \
        cinnangles-sans.mcbefont examples/files.json figma-plugin.zip \
        licenses/Unifont-OFL-1.1.txt licenses/THIRD_PARTY_NOTICES.md
    (cd "$here/web" && find . -type f | sed 's|^\./||')
    (cd "$here/examples" && find . -type f | sed 's|^\./|examples/|')
)"
status=0
if [[ -f "$site/cinnangles-sans.mcbefont" ]]; then
    cmp "$here/../../assets/licenses/Unifont-OFL-1.1.txt" "$site/licenses/Unifont-OFL-1.1.txt"
    cmp "$here/../../THIRD_PARTY_NOTICES.md" "$site/licenses/THIRD_PARTY_NOTICES.md"
fi
while IFS= read -r file; do
    if ! grep -qxF "$file" <<<"$expected"; then
        printf 'unexpected file in site: %s\n' "$file" >&2
        status=1
    fi
done < <(cd "$site" && find . -type f | sed 's|^\./||' | sort)
exit $status
