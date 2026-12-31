#!/usr/bin/env bash
# Sourced by build-apk.sh with its NDK, staging paths and runtime manifest lookup.

# Package the optional Turnip driver and the libadrenotools loader that replaces the system driver.
# CINNABAR_ANDROID_TURNIP names an arm64 Turnip library or an AdrenoTools driver ZIP; without it the
# APK ships neither, and Settings hides the choice. File names are shared with render_setup/turnip.rs.
build_adrenotools() {
    local driver="${CINNABAR_ANDROID_TURNIP:-}"
    [[ -n "$driver" ]] || return 0
    [[ -f "$driver" ]] || { echo "CINNABAR_ANDROID_TURNIP is not a file: $driver" >&2; exit 1; }
    python3 "$here/turnip.py" "$driver" "$libs/libvulkan_turnip.so"

    local source="$out/adrenotools" build="$out/adrenotools-build" repository revision
    read -r repository revision < <(python3 -c 'import json,sys; tools = json.load(open(sys.argv[1]))["adrenotools"]; print(tools["repository"], tools["revision"])' "$here/runtime.json")
    rm -rf "$source"
    git init -q "$source"
    git -C "$source" fetch -q --depth 1 "$repository" "$revision"
    git -C "$source" checkout -q FETCH_HEAD
    # The commit records its one submodule's revision, so both sources are pinned.
    git -C "$source" submodule update -q --init
    cmake -S "$source" -B "$build" -G Ninja \
        -DCMAKE_TOOLCHAIN_FILE="$ndk/build/cmake/android.toolchain.cmake" \
        -DANDROID_ABI="$abi" -DANDROID_PLATFORM="android-$min_sdk" -DANDROID_STL=c++_static \
        -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=ON \
        -DCMAKE_SHARED_LINKER_FLAGS="$page_flags"
    cmake --build "$build" --parallel "${CARGO_BUILD_JOBS:-4}"
    local library
    while IFS= read -r library; do
        "$toolchain/bin/llvm-strip" --strip-unneeded -o "$libs/$(basename "$library")" "$library"
        chmod 0755 "$libs/$(basename "$library")"
    done < <(find "$build" -name '*.so' -type f)
    for library in adrenotools hook_impl main_hook; do
        [[ -f "$libs/lib$library.so" ]] || { echo "lib$library.so was not built" >&2; exit 1; }
    done
}
