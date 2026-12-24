#!/bin/sh
# Checks that jpegli and libaom were compiled with their code for AVX-512, in the build folder given as
# the first argument. A compiler that cannot do it, such as MSVC, leaves it out without an error.
set -eu

folder=${1:?usage: check-avx512.sh <folder>}

check() {
    found=
    for library in $(find "$folder" -type f \( -name "lib$1.a" -o -name "$1.lib" \)); do
        found=yes
        if ! LC_ALL=C grep -aq "$2" "$library"; then
            echo "$library has no code for AVX-512" >&2
            exit 1
        fi
    done
    if [ -z "$found" ]; then
        echo "$1 is not in $folder" >&2
        exit 1
    fi
    echo "$1 has code for AVX-512"
}

# Highway puts the code for each kind of CPU into a namespace.
check jpegli-static N_AVX3
check aom avx512
