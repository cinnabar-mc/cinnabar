#!/usr/bin/env bash
# Sourced by build-apk.sh with its NDK, staging paths and runtime manifest lookup.

# Package the Turnip driver that runtime.json pins and libadrenotools, which loads it in place of the
# system driver. CINNABAR_ANDROID_TURNIP names another arm64 Turnip library or AdrenoTools driver ZIP;
# `none` ships neither, and Settings then hides the choice.
build_adrenotools() {
    local driver="${CINNABAR_ANDROID_TURNIP:-}"
    [[ "$driver" != none ]] || return 0
    python3 "$here/turnip.py" "$libs" "$out/turnip" ${driver:+"$driver"}

    local repository revision platform libraries
    read -r repository revision platform libraries < <(python3 -c '
import json, sys
tools = json.load(open(sys.argv[1]))["adrenotools"]
print(tools["repository"], tools["revision"], tools["min_sdk"], tools["library"], *tools["hooks"])
' "$here/runtime.json")
    local source="$out/adrenotools" build="$out/adrenotools-build"
    rm -rf "$source"
    git init -q "$source"
    git -C "$source" fetch -q --depth 1 "$repository" "$revision"
    git -C "$source" checkout -q FETCH_HEAD
    # The commit records its one submodule's revision, so both sources are pinned.
    git -C "$source" submodule update -q --init
    # Its CMake files read CMAKE_ANDROID_ARCH_ABI before the toolchain sets it.
    cmake -S "$source" -B "$build" -G Ninja \
        -DCMAKE_TOOLCHAIN_FILE="$ndk/build/cmake/android.toolchain.cmake" \
        -DANDROID_ABI="$abi" -DCMAKE_ANDROID_ARCH_ABI="$abi" \
        -DANDROID_PLATFORM="android-$platform" -DANDROID_STL=c++_static \
        -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=ON \
        -DCMAKE_SHARED_LINKER_FLAGS="$page_flags"
    local library targets=()
    for library in $libraries; do
        library="${library#lib}"
        targets+=("${library%.so}")
    done
    cmake --build "$build" --target "${targets[@]}" --parallel "${CARGO_BUILD_JOBS:-4}"
    for library in $libraries; do
        "$toolchain/bin/llvm-strip" --strip-unneeded -o "$libs/$library" \
            "$(find "$build" -name "$library" -type f)"
        chmod 0755 "$libs/$library"
    done
}
