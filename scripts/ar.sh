#!/bin/sh
# Portable archiver shim for small Linux images that ship llvm-ar but not GNU ar.
# cc-rs/ring invoke $AR; prefer the system ar, then fall back to llvm-ar.
if command -v ar >/dev/null 2>&1; then
    exec ar "$@"
fi
if command -v llvm-ar >/dev/null 2>&1; then
    exec llvm-ar "$@"
fi
if command -v gcc-ar >/dev/null 2>&1; then
    exec gcc-ar "$@"
fi
echo "error: no archiver found (install binutils or llvm)" >&2
exit 1
