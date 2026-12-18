// Plank's 26.4 worldgen probe: it bootstraps the official server's registries and asks the
// game for the overworld multi-noise parameter list (every ice caves point) and the biome it
// selects for a deterministic set of climate targets, on and just outside interval borders.
// It prints text; the committed copy is `tests/fixtures/26.4/worldgen/biome_cases.txt` and
// Plank's multi-noise search is tested against it. It is Plank's own code: it calls the game,
// it does not contain or copy it.
//
//   java -cp <server jar>:<libraries...> BiomeCases.java <out.txt>

import com.mojang.datafixers.util.Pair;

import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Random;

import net.minecraft.SharedConstants;
import net.minecraft.core.Holder;
import net.minecraft.core.HolderLookup;
import net.minecraft.core.registries.Registries;
import net.minecraft.data.registries.VanillaRegistries;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.level.biome.Biome;
import net.minecraft.world.level.biome.Climate;
import net.minecraft.world.level.biome.MultiNoiseBiomeSourceParameterList;

public final class BiomeCases {
  /** Axes of a parameter point, in output order. */
  static final String[] AXES = {
    "temperature", "humidity", "continentalness", "erosion", "depth", "weirdness"
  };

  static Climate.Parameter[] axes(final Climate.ParameterPoint point) {
    return new Climate.Parameter[] {
      point.temperature(),
      point.humidity(),
      point.continentalness(),
      point.erosion(),
      point.depth(),
      point.weirdness()
    };
  }

  static String name(final Holder<Biome> biome) {
    return biome.unwrapKey().orElseThrow().identifier().toString();
  }

  static String targetLine(final Climate.ParameterList<Holder<Biome>> list, final long[] target) {
    Climate.TargetPoint point =
        new Climate.TargetPoint(
            target[0], target[1], target[2], target[3], target[4], target[5]);
    StringBuilder line = new StringBuilder("target");
    for (long value : target) {
      line.append(' ').append(value);
    }
    line.append(' ').append(name(list.findValue(point)));
    return line.toString();
  }

  public static void main(final String[] args) throws Exception {
    if (args.length != 1) {
      System.err.println("usage: BiomeCases <out.txt>");
      System.exit(2);
    }

    SharedConstants.tryDetectVersion();
    Bootstrap.bootStrap();
    HolderLookup.Provider lookup = VanillaRegistries.createWorldLookup();
    Climate.ParameterList<Holder<Biome>> parameters =
        new MultiNoiseBiomeSourceParameterList(
                MultiNoiseBiomeSourceParameterList.Preset.OVERWORLD,
                lookup.lookupOrThrow(Registries.BIOME))
            .parameters();

    StringBuilder out = new StringBuilder(1 << 16);
    out.append("# vanilla 26.4 overworld multi-noise parameter list\n");
    out.append("count ").append(parameters.values().size()).append('\n');

    for (Pair<Climate.ParameterPoint, Holder<Biome>> pair : parameters.values()) {
      String biome = name(pair.getSecond());
      if (!biome.equals("minecraft:ice_caves")) {
        continue;
      }
      out.append("point ").append(biome);
      for (Climate.Parameter axis : axes(pair.getFirst())) {
        out.append(' ').append(axis.min()).append(' ').append(axis.max());
      }
      out.append(' ').append(pair.getFirst().offset()).append('\n');
    }

    List<long[]> targets = new ArrayList<>();
    Random random = new Random(0x5EEDL);
    for (int i = 0; i < 60; i++) {
      long[] target = new long[6];
      for (int axis = 0; axis < 6; axis++) {
        target[axis] = random.nextInt(20_001) - 10_000;
      }
      targets.add(target);
    }
    // On and just outside every border of the underground points, the axes not being moved
    // at their midpoint.
    for (Pair<Climate.ParameterPoint, Holder<Biome>> pair : parameters.values()) {
      Climate.Parameter[] pointAxes = axes(pair.getFirst());
      if (pointAxes[4].min() < 2_000) {
        continue;
      }
      for (int axis = 0; axis < 6; axis++) {
        for (long value : new long[] {
          pointAxes[axis].min() - 1, pointAxes[axis].min(),
          pointAxes[axis].max(), pointAxes[axis].max() + 1
        }) {
          long[] target = new long[6];
          for (int other = 0; other < 6; other++) {
            target[other] = other == axis
                ? value
                : (pointAxes[other].min() + pointAxes[other].max()) / 2;
          }
          targets.add(target);
        }
      }
    }

    // Every target's answer, then a subset that keeps every cave biome and stays inside a
    // few hundred lines.
    List<String> lines = new ArrayList<>();
    for (long[] target : targets) {
      lines.add(targetLine(parameters, target));
    }
    List<String> required = List.of(
        "minecraft:ice_caves", "minecraft:sulfur_caves", "minecraft:dripstone_caves",
        "minecraft:deep_dark", "minecraft:lush_caves");
    List<String> kept = new ArrayList<>();
    java.util.Map<String, Integer> perBiome = new java.util.HashMap<>();
    for (String line : lines) {
      String biome = line.substring(line.lastIndexOf(' ') + 1);
      if (required.contains(biome) && perBiome.getOrDefault(biome, 0) < 25) {
        kept.add(line);
        perBiome.merge(biome, 1, Integer::sum);
      }
    }
    int stride = Math.max(1, lines.size() / Math.max(1, 230 - kept.size()));
    for (int i = 0; i < lines.size() && kept.size() < 230; i += stride) {
      if (!kept.contains(lines.get(i))) {
        kept.add(lines.get(i));
      }
    }
    // Replay the kept targets in printed order on a fresh list: the game's previous-result
    // cache makes the answers order-dependent.
    Climate.ParameterList<Holder<Biome>> replay =
        new MultiNoiseBiomeSourceParameterList(
                MultiNoiseBiomeSourceParameterList.Preset.OVERWORLD,
                lookup.lookupOrThrow(Registries.BIOME))
            .parameters();
    for (String line : kept) {
      String[] parts = line.split(" ");
      long[] target = new long[6];
      for (int axis = 0; axis < 6; axis++) {
        target[axis] = Long.parseLong(parts[axis + 1]);
      }
      out.append(targetLine(replay, target)).append('\n');
    }

    Files.writeString(Path.of(args[0]), out.toString(), StandardCharsets.UTF_8);
  }
}
