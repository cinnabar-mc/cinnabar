#!/bin/sh
# Stands in for ffmpeg: software copies its input to the output file, and hardware leaves a
# partial file and fails after the bytes named by the output, such as clip-262144.mp4.
for output; do :; done
case "$*" in
*_videotoolbox*)
    limit=${output##*-}
    head -c "${limit%.mp4}" >"$output"
    exit 1
    ;;
esac
exec cat >"$output"
