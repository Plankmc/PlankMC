#!/usr/bin/env bash
# Chunk generation benchmark job: Plank and Paper on one clean Linux machine, no Docker.
#
# Payload layout (next to this script):
#   bench.env                    MACHINE, ORDER ("plank paper" or "paper plank"), REPS, ...
#   bin/plank, bin/worldlab      release binaries
#   paper/paper.jar              the Paper server jar (Paperclip)
#   paper/cache/                 Paperclip's cache (the vanilla server jar), so no download
#   paper/paper-global.yml       Paper's default global configuration
#   paper/Chunky.jar             the Chunky plugin (bulk workload only)
#   jre/ (optional)              a Java 25 runtime; downloaded when absent
#
# Workloads are named <kind>-r<radius>: spawn (a client at the world spawn, view distance R),
# far (the same after `setworldspawn $FAR_X 64 $FAR_Z`) and bulk (Plank's start-up pregeneration
# or Paper's Chunky over the (2R+1)^2 square around the spawn chunk).
#
# Every run uses a fresh world. Results go to ../out (or $OUT). See `worldlab chunkgen` and
# docs/benchmarks.md.
set -u
cd "$(dirname "$0")"
ROOT=$PWD
OUT=${OUT:-$ROOT/../out}
mkdir -p "$OUT/results"
exec > >(tee -a "$OUT/run.log") 2>&1

MACHINE=machine
ORDER="plank paper"
REPS=3
SEED=1234567
HEAP=6G
FAR_X=40000
FAR_Z=40000
# Stop starting new runs after this many seconds, so the results still come back.
BUDGET=2700
# The longest a view workload may stream (a cut stream is reported as such by its chunk count).
VIEW_LIMIT=900
# Seconds without a new chunk that end a view stream (once it is past its last ring).
QUIET=5
# Paper's `chunk-system.worker-threads` for the view and bulk workloads (-1: Paper's default).
# Plank generates on demand with min(cpus / 2, 4) workers and pregenerates with cpus - 1.
PAPER_WORKERS_VIEW=-1
PAPER_WORKERS_BULK=-1
WORKLOADS="spawn-r16 spawn-r32 far-r32 bulk-r32"
JRE_URL="https://github.com/adoptium/temurin25-binaries/releases/download/jdk-25.0.5%2B8/OpenJDK25U-jre_x64_linux_hotspot_25.0.5_8.tar.gz"
[ -f bench.env ] && . ./bench.env
START=$(date +%s)
PASSWORD=chunkgen
WL=$ROOT/bin/worldlab

echo "== machine $MACHINE, order $ORDER, reps $REPS, seed $SEED, heap $HEAP, workloads $WORKLOADS"
echo "== Paper workers view $PAPER_WORKERS_VIEW bulk $PAPER_WORKERS_BULK, quiet $QUIET s"
lscpu > "$OUT/lscpu.txt"
free -m > "$OUT/free.txt"
nproc > "$OUT/nproc.txt"
grep -m1 "model name" /proc/cpuinfo
nproc
free -m | head -2

if [ ! -x jre/bin/java ]; then
  echo "== downloading Java 25"
  curl -fsSL --retry 3 -o jre.tgz "$JRE_URL" || { echo "Java download failed"; exit 3; }
  mkdir -p jre && tar xzf jre.tgz -C jre --strip-components=1 && rm jre.tgz
fi
JAVA=$ROOT/jre/bin/java
"$JAVA" -version 2>&1 | tee "$OUT/java.txt"

# Aikar's flags (the usual Paper recommendation) with a fixed heap.
JVM_FLAGS="-Xms$HEAP -Xmx$HEAP -XX:+IgnoreUnrecognizedVMOptions -XX:+UseG1GC -XX:+ParallelRefProcEnabled \
-XX:MaxGCPauseMillis=200 -XX:+UnlockExperimentalVMOptions -XX:+DisableExplicitGC -XX:+AlwaysPreTouch \
-XX:G1NewSizePercent=30 -XX:G1MaxNewSizePercent=40 -XX:G1HeapRegionSize=8M -XX:G1ReservePercent=20 \
-XX:G1HeapWastePercent=5 -XX:G1MixedGCCountTarget=4 -XX:InitiatingHeapOccupancyPercent=15 \
-XX:G1MixedGCLiveThresholdPercent=90 -XX:G1RSetUpdatingPauseTimePercent=5 -XX:SurvivorRatio=32 \
-XX:+PerfDisableSharedMem -XX:MaxTenuringThreshold=1 -Dusing.aikars.flags=https://mcflags.emc.gs \
-Daikars.new.flags=true"
echo "$JVM_FLAGS" > "$OUT/jvm-flags.txt"

# Server folders, kept between runs (only the world is deleted).
mkdir -p srv/plank srv/paper/config srv/paper/plugins keep
cp paper/paper.jar srv/paper/paper.jar
cp -r paper/cache srv/paper/
echo "eula=true" > srv/paper/eula.txt
# Lift Paper's per-player chunk rate limits (load 100/s, send 75/s by default): Plank has none,
# and the bench measures generation, not pacing.
sed -e 's/player-max-chunk-load-rate: .*/player-max-chunk-load-rate: -1.0/' \
    -e 's/player-max-chunk-send-rate: .*/player-max-chunk-send-rate: -1.0/' \
    -e 's/player-max-chunk-generate-rate: .*/player-max-chunk-generate-rate: -1.0/' \
    paper/paper-global.yml > paper-global.base.yml
grep -A3 "chunk-loading-basic" paper-global.base.yml
printf 'settings:\n  allow-end: false\n' > srv/paper/bukkit.yml
printf '[levels]\nallow-end = false\n' > srv/plank/plank.toml
echo "eula=true" > srv/plank/eula.txt

properties() { # $1 = extra lines
  cat <<EOF
online-mode=false
white-list=false
enforce-secure-profile=false
server-ip=127.0.0.1
server-port=25565
enable-rcon=true
rcon.port=25575
rcon.password=$PASSWORD
level-name=world
level-type=minecraft\:normal
level-seed=$SEED
generate-structures=true
view-distance=32
simulation-distance=10
allow-nether=false
spawn-protection=0
allow-flight=true
max-players=5
pause-when-empty-seconds=-1
network-compression-threshold=256
$1
EOF
}

stamp() { while IFS= read -r line; do printf '%s %s\n' "$(date +%s.%N)" "$line"; done; }

stop_server() { # $1 = pid
  "$WL" chunkgen rcon --rcon-password $PASSWORD stop >/dev/null 2>&1
  for _ in $(seq 1 240); do kill -0 "$1" 2>/dev/null || return 0; sleep 0.5; done
  echo "server $1 did not stop; killing"; kill -9 "$1" 2>/dev/null; sleep 1
}

run_one() { # $1 server, $2 workload, $3 rep
  local server=$1 workload=$2 rep=$3 dir=$ROOT/srv/$1 extra="" pid
  local name="$server-$workload-$rep" result="$OUT/results/$server-$workload-$rep.json"
  local labels="--server $server --machine $MACHINE --workload $workload --rep $rep --out $result"
  echo "== $(date +%T) $name"
  rm -rf "$dir"/world* "$dir"/logs
  rm -f "$dir"/plugins/Chunky*.jar
  local radius=${workload##*-r} kind=${workload%%-r*}
  if [ "$kind" = bulk ]; then
    if [ "$server" = plank ]; then extra="plank-pregen-radius=$radius"; else cp paper/Chunky.jar "$dir/plugins/"; fi
  fi
  if [ "$server" = paper ]; then
    local workers=$PAPER_WORKERS_VIEW
    [ "$kind" = bulk ] && workers=$PAPER_WORKERS_BULK
    sed -e "s/^  worker-threads: .*/  worker-threads: $workers/" paper-global.base.yml > "$dir/config/paper-global.yml"
  fi
  properties "$extra" > "$dir/server.properties"
  if [ "$server" = plank ]; then
    (cd "$dir" && exec "$ROOT/bin/plank" --dir "$dir" --nogui < /dev/null) > >(stamp > "$OUT/logs/$name.log") 2>&1 &
  else
    (cd "$dir" && exec "$JAVA" $JVM_FLAGS -jar paper.jar --nogui < /dev/null) > >(stamp > "$OUT/logs/$name.log") 2>&1 &
  fi
  pid=$!
  local target="--rcon-password $PASSWORD --pid $pid"
  case "$kind" in
    spawn) "$WL" chunkgen view $target $labels --view-distance "$radius" --limit "$VIEW_LIMIT" --quiet "$QUIET" ;;
    far)   "$WL" chunkgen view $target $labels --view-distance "$radius" --limit "$VIEW_LIMIT" --quiet "$QUIET" --spawn "$FAR_X,$FAR_Z" ;;
    bulk)
      if [ "$server" = plank ]; then
        "$WL" chunkgen rcon --rcon-password $PASSWORD "save-all flush" &&
          "$WL" chunkgen plank-pregen $labels --log "$OUT/logs/$name.log"
      else
        "$WL" chunkgen chunky $target $labels --radius "$radius" --log "$OUT/logs/$name.log"
      fi ;;
  esac
  local status=$?
  stop_server $pid
  wait $pid 2>/dev/null
  if [ $status -ne 0 ] || [ ! -f "$result" ]; then echo "!! $name failed ($status)"; return; fi
  if [ "$kind" = bulk ]; then
    "$WL" chunkgen scan --world "$dir/world" --result "$result" --square-radius "$radius"
  else
    "$WL" chunkgen scan --world "$dir/world" --result "$result"
  fi
  if [ "$rep" = 1 ]; then rm -rf "keep/$server-$workload"; mv "$dir/world" "keep/$server-$workload"; fi
}

mkdir -p "$OUT/logs"
for rep in $(seq 1 "$REPS"); do
  for server in $ORDER; do
    for workload in $WORKLOADS; do
      if [ $(( $(date +%s) - START )) -gt "$BUDGET" ]; then echo "!! budget spent, skipping $server-$workload-$rep"; continue; fi
      run_one "$server" "$workload" "$rep"
    done
  done
done
grep -H -i "worker threads" "$OUT"/logs/paper-*-1.log 2>/dev/null | sed 's|.*/logs/||' 

# Same content? Statistical comparison of the first repetition's worlds (chunks full on both).
for workload in $WORKLOADS; do
  [ -d "keep/paper-$workload" ] && [ -d "keep/plank-$workload" ] || continue
  center=$(python3 -c "import json,sys; c=json.load(open(sys.argv[1]))['center']; print(f'{c[0]},{c[1]}')" \
    "$OUT/results/plank-$workload-1.json" 2>/dev/null || echo "0,0")
  radius=${workload##*-r}
  echo "== compare-stats $workload around chunk $center radius $radius"
  "$WL" compare-stats --a "keep/paper-$workload" --b "keep/plank-$workload" --type normal \
    --seed "$SEED" --radius "$radius" --center="$center" --report "$OUT/stats-$workload" 2>&1 | tail -5
done
"$WL" chunkgen report "$OUT/results" | tee "$OUT/report.md"
# The results again inside the log, for platforms that return only the log.
echo "== results archive (base64 tar.gz)"
(cd "$OUT" && tar czf - results lscpu.txt free.txt java.txt $(find . -path "./stats-*" \( -name "*.json" -o -name "*.md" -o -name "*.txt" \)) 2>/dev/null) | base64 -w 0
echo
echo "== end of results archive"
echo "== done in $(( $(date +%s) - START )) s"
