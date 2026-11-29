#!/usr/bin/env bash
# Builds PlankSeed.jar inside a JDK 25 container (never on the developer PC).
#   build.sh <paper-runtime-dir> <out-dir>
# <paper-runtime-dir> is a Paper runtime cache (target/plank-paper-cache/<build>/): the patched
# server jar under versions/ and the libraries/ are the compile classpath. The jar is written
# to <out-dir>/PlankSeed.jar. Files go in and out with `docker cp`, not bind mounts, so it also
# works where the Docker daemon cannot see this machine's paths.
set -euo pipefail
runtime=$1
out=$(mkdir -p "$2" && cd "$2" && pwd)
here=$(cd "$(dirname "$0")" && pwd)
id=$(docker create -w /build eclipse-temurin:25-jdk bash -ec '
  cp=$(find /build/paper -name "*.jar" | paste -sd:)
  mkdir -p classes
  javac -proc:none -nowarn -cp "$cp" -d classes $(find src -name "*.java")
  cp plugin.yml classes/
  jar --create --file PlankSeed.jar -C classes .
')
trap 'docker rm -f -v "$id" >/dev/null' EXIT
docker cp "$here/src" "$id:/build/src"
docker cp "$here/plugin.yml" "$id:/build/plugin.yml"
docker cp "$runtime" "$id:/build/paper"
docker start -a "$id"
docker cp "$id:/build/PlankSeed.jar" "$out/PlankSeed.jar"
