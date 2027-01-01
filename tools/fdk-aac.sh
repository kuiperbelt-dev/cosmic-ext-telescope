#!/usr/bin/env bash
# Fetches the source of the Fraunhofer FDK AAC library, unchanged, and checks it. Usage: tools/fdk-aac.sh FILE
set -euo pipefail
file=${1:?usage: fdk-aac.sh FILE}
sum=829b6b89eef382409cda6857fd82af84fabb63417b08ede9ea7a553f811cb79e
ok() { echo "$sum  $file" | sha256sum --check --status 2> /dev/null; }
if ! ok; then
    mkdir -p "$(dirname "$file")"
    curl -sSfL --retry 3 -o "$file" \
        https://downloads.sourceforge.net/project/opencore-amr/fdk-aac/fdk-aac-2.0.3.tar.gz
    ok || { echo "$file is not the expected source of fdk-aac 2.0.3" >&2; rm -f "$file"; exit 1; }
fi
