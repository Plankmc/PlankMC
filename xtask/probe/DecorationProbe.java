// Runs DecorationGolden (our oracle, copied from the M12 notes) for one case and keeps only
// its compact result lines. It is Plank's own code: it calls the game, it contains no game
// code.
//
//   java -cp <server jar>:<libraries...> DecorationProbe.java <out.txt>
//
// The case is fixed here while the oracle is proven against the 26.3 jar; the 26.4 run uses
// the case list in the file's CASES property.

import java.nio.file.Files;
import java.nio.file.Path;

public final class DecorationProbe {
  static long mix(long hash, int value) {
    return (hash ^ value) * 0x100000001b3L;
  }

  public static void main(final String[] args) throws Exception {
    Files.writeString(Path.of("eula.txt"), "eula=true\n");
    long seed = Long.parseLong(System.getProperty("seed", "0"));
    Files.writeString(
        Path.of("server.properties"),
        "level-seed=" + seed + "\n"
            + "generate-structures=" + (Boolean.getBoolean("structures") ? "true" : "false") + "\n"
            + "online-mode=false\n"
            + "server-port=0\n"
            + "spawn-protection=0\n"
            + "sync-chunk-writes=false\n");
    System.setProperty("out", args[0]);
    System.setProperty("nohalt", "true");
    String cases = System.getProperty("cases", "5,7");
    DecorationGolden.main(cases.isEmpty() ? new String[0] : cases.split(" "));
    Path trace = Path.of(args[0]);
    try {
    StringBuilder kept = new StringBuilder();
    if (Boolean.getBoolean("spawn_only")) {
      for (String line : Files.readAllLines(trace)) {
        if (line.startsWith("SD ") || line.startsWith("S ") || line.startsWith("SE ")
            || line.startsWith("XL ") || line.startsWith("FAIL ")) {
          kept.append(line).append('\n');
        }
      }
      Files.writeString(trace, kept.toString());
      return;
    }
    if (Boolean.getBoolean("summary")) {
      for (String line : Files.readAllLines(trace)) {
        if (line.startsWith("X") || line.startsWith("K ") || line.startsWith("N ")
            || line.startsWith("S") || line.startsWith("SD ")
            || Boolean.getBoolean("worldspawn") && (line.startsWith("SPAWN") || line.startsWith("ORIGIN "))
            || Boolean.getBoolean("startDump") && line.startsWith("KD ")
            || line.startsWith("FAIL ") || line.startsWith("\tat ") || line.startsWith("Q ")
            || Boolean.getBoolean("features") && line.startsWith("T ")) {
          kept.append(line).append('\n');
        }
      }
      Files.writeString(trace, kept.toString());
      return;
    }
    java.util.Map<String, long[]> totals = new java.util.TreeMap<>();
    for (String line : Files.readAllLines(trace)) {
      if (line.startsWith("T ")) {
        String[] parts = line.split(" ");
        // T <case> <x> <z> <feature> <writes> <hash>
        long writes = Long.parseLong(parts[5]);
        long hash = Long.parseLong(parts[6]);
        long[] total = totals.computeIfAbsent(parts[4], key -> new long[] {0, 0xcbf29ce484222325L});
        total[0] += writes;
        total[1] = mix(mix(mix(total[1], (int) writes), (int) hash), (int) (hash >>> 32));
      }
    }
    java.util.List<String> terrain = new java.util.ArrayList<>();
    int frames = 0;
    for (String line : Files.readAllLines(trace)) {
      if (line.startsWith("C ") || line.startsWith("P ") || line.startsWith("NY ") || line.startsWith("FAIL ")) {
        kept.append(line).append('\n');
        frames = line.startsWith("FAIL ") ? 12 : 0;
      } else if (line.startsWith("R ")) {
        terrain.add(line);
      } else if (line.startsWith("RS ") || line.startsWith("RD ") || line.startsWith("RDN ") || line.startsWith("LD ")) {
        terrain.add(line);
      } else if (frames > 0 && line.startsWith("\tat ")) {
        kept.append(line).append('\n');
        frames--;
      }
    }
    // Last, so the log tail keeps them: the per-feature totals and the terrain hashes.
    for (var entry : totals.entrySet()) {
      if (entry.getValue()[0] > 0) {
        kept.append("F ").append(entry.getKey()).append(' ').append(entry.getValue()[0]).append(' ').append(entry.getValue()[1]).append('\n');
      }
    }
    for (String line : terrain) kept.append(line).append('\n');
    Files.writeString(trace, kept.toString());
    } finally {
      Runtime.getRuntime().halt(0);
    }
  }
}
