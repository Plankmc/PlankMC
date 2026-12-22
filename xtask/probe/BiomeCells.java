// Plank's biome-cells probe: it bootstraps the official server's registries, builds the
// overworld climate sampler for seed 1234567890 the way chunk biome creation does, and prints
// the climate targets (point-sampled and volume-sampled) and the selected biomes at the three
// cells where Plank's 26.3 overworld differed from Paper in the world-lab comparison, plus
// priming experiments with fresh parameter lists that show whether a tied answer depends on
// the previous search on the thread. It is Plank's own code: it calls the game, it does not
// contain or copy it.
//
//   java -cp <server jar>:<libraries...> BiomeCells.java <out.txt>

import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Locale;

import net.minecraft.SharedConstants;
import net.minecraft.core.Holder;
import net.minecraft.core.HolderLookup;
import net.minecraft.core.registries.Registries;
import net.minecraft.data.registries.VanillaRegistries;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.level.biome.Biome;
import net.minecraft.world.level.biome.BiomeResolver;
import net.minecraft.world.level.biome.Climate;
import net.minecraft.world.level.biome.MultiNoiseBiomeSource;
import net.minecraft.world.level.biome.MultiNoiseBiomeSourceParameterList;
import net.minecraft.world.level.levelgen.NoiseGeneratorSettings;
import net.minecraft.world.level.levelgen.RandomState;
import net.minecraft.world.level.levelgen.LegacyRandomSource;
import net.minecraft.world.level.levelgen.Noises;
import net.minecraft.world.level.levelgen.densityfunction.DensityBuffer;
import net.minecraft.world.level.levelgen.densityfunction.DensityVolume;
import net.minecraft.world.level.levelgen.synth.Noise;
import net.minecraft.world.level.levelgen.synth.NormalNoise;
import net.minecraft.world.level.levelgen.synth.PerlinNoise;

public final class BiomeCells {
  static final long SEED = 1234567890L;
  /** Quart cells of interest: A (-17,0,-10), B (-14,1,-31), C column (21,*,14). */
  static final int[][] CELLS = {{-17, 0, -10}, {-14, 1, -31}, {21, -16, 14}, {21, 5, 14}, {21, 79, 14}};

  final StringBuilder out = new StringBuilder(1 << 16);

  public static void main(String[] args) throws Exception {
    if (args.length != 1) {
      System.err.println("usage: BiomeCells <out.txt>");
      System.exit(2);
    }
    SharedConstants.tryDetectVersion();
    Bootstrap.bootStrap();
    BiomeCells probe = new BiomeCells();
    probe.run();
    Files.writeString(Path.of(args[0]), probe.out, StandardCharsets.UTF_8);
  }

  void run() throws Exception {
    HolderLookup.Provider lookup = VanillaRegistries.createWorldLookup();
    Holder<NoiseGeneratorSettings> settings =
        lookup.lookupOrThrow(Registries.NOISE_SETTINGS).getOrThrow(NoiseGeneratorSettings.OVERWORLD);
    RandomState randomState =
        RandomState.create(lookup.lookupOrThrow(Registries.NOISE), SEED, settings.value());
    HolderLookup.RegistryLookup<Biome> biomes = lookup.lookupOrThrow(Registries.BIOME);

    Climate.Sampler sampler = randomState.createClimateSampler(
        net.minecraft.world.level.levelgen.densityfunction.SamplerContext.builder().enableCaches().build());

    // Point targets and float bits at each cell.
    for (int[] cell : CELLS) {
      Climate.TargetPoint point = sampler.sample(cell[0], cell[1], cell[2]);
      line("pointq " + cell[0] + " " + cell[1] + " " + cell[2] + " " + q(point));
      line("pointf " + cell[0] + " " + cell[1] + " " + cell[2] + " "
          + bits(sampler.temperature().sampleValue(cell[0] * 4, cell[1] * 4, cell[2] * 4)) + " "
          + bits(sampler.humidity().sampleValue(cell[0] * 4, cell[1] * 4, cell[2] * 4)) + " "
          + bits(sampler.continentalness().sampleValue(cell[0] * 4, cell[1] * 4, cell[2] * 4)) + " "
          + bits(sampler.erosion().sampleValue(cell[0] * 4, cell[1] * 4, cell[2] * 4)) + " "
          + bits(sampler.depth().sampleValue(cell[0] * 4, cell[1] * 4, cell[2] * 4)) + " "
          + bits(sampler.weirdness().sampleValue(cell[0] * 4, cell[1] * 4, cell[2] * 4)));
    }

    // Volume targets and resolver biomes for the three chunks, filled in the official order
    // (sections ascending, then x, y, z) through a fresh parameter list's biome source.
    int[][] chunks = {{-5, -3}, {-4, -8}, {5, 3}};
    for (int[] chunk : chunks) {
      fillChunk(randomState, biomes, chunk[0], chunk[1]);
    }
    // Recompute the volume targets cell by cell for the report.
    int[][] cells = {{-17, 0, -10}, {-14, 1, -31}, {21, -16, 14}, {21, 5, 14}, {21, 79, 14}, {21, 0, 14}};
    for (int[] cell : cells) {
      int cx = Math.floorDiv(cell[0], 4);
      int cz = Math.floorDiv(cell[2], 4);
      int[][] buffers = chunkBuffers(randomState, cx, cz);
      int lx = cell[0] - cx * 4;
      int ly = cell[1] + 16;
      int lz = cell[2] - cz * 4;
      int index = ly + (lx + lz * 4) * 96;
      float[] f = new float[6];
      for (int a = 0; a < 6; a++) {
        f[a] = Float.intBitsToFloat(buffers[a][index]);
      }
      Climate.TargetPoint t = Climate.target(f[0], f[1], f[2], f[3], f[4], f[5]);
      line("volq " + cell[0] + " " + cell[1] + " " + cell[2] + " " + q(t));
      line("volf " + cell[0] + " " + cell[1] + " " + cell[2] + " "
          + hex(f[0]) + " " + hex(f[1]) + " " + hex(f[2]) + " " + hex(f[3]) + " " + hex(f[4]) + " " + hex(f[5]));
    }

    // Priming experiments on fresh overworld parameter lists (each has its own previous-result
    // state): search target A alone, after a lush target, and after a jungle target.
    Climate.TargetPoint targetA = volTarget(randomState, -17, 0, -10);
    Climate.TargetPoint targetLush = volTarget(randomState, 21, 0, 14);
    Climate.TargetPoint targetB = volTarget(randomState, -14, 1, -31);
    line("prime A-alone " + name(freshList(biomes).findValue(targetA)));
    Climate.ParameterList<Holder<Biome>> lushFirst = freshList(biomes);
    line("prime lush-then-A setup " + name(lushFirst.findValue(targetLush)) + " then " + name(lushFirst.findValue(targetA)));
    Climate.ParameterList<Holder<Biome>> jungleFirst = freshList(biomes);
    line("prime B-then-A setup " + name(jungleFirst.findValue(targetB)) + " then " + name(jungleFirst.findValue(targetA)));
    line("TARGETA " + q(targetA));
    line("TARGETB " + q(targetB));
    line("TARGETLUSH " + q(targetLush));
    primitives(lookup);
  }

  /** Primitive isolation: raw perlin, a normal-noise stack, and their volume forms. */
  void primitives(HolderLookup.Provider lookup) {
    double[][] points = {{0.0, 0.0, 0.0}, {84.0, -64.0, 56.0}, {12.34, 56.78, -90.12}, {-56.0, 4.0, -124.0}, {0.1, 0.2, 0.3}};
    net.minecraft.world.level.levelgen.XoroshiroRandomSource xoro =
        new net.minecraft.world.level.levelgen.XoroshiroRandomSource(42L);
    for (int i = 0; i < 3; i++) {
      line("xoro " + i + " " + xoro.nextDouble());
    }
    LegacyRandomSource probeRandom = new LegacyRandomSource(42L);
    for (int i = 0; i < 5; i++) {
      line("rand " + i + " " + probeRandom.nextDouble() + " " + probeRandom.nextInt(256) + " " + probeRandom.nextLong());
    }
    PerlinNoise perlin = new PerlinNoise(new LegacyRandomSource(42L));
    try {
      java.lang.reflect.Field offsets = perlin.getClass().getSuperclass().getDeclaredField("offsetX");
      offsets.setAccessible(true);
      java.lang.reflect.Field oy = perlin.getClass().getSuperclass().getDeclaredField("offsetY");
      oy.setAccessible(true);
      java.lang.reflect.Field oz = perlin.getClass().getSuperclass().getDeclaredField("offsetZ");
      oz.setAccessible(true);
      java.lang.reflect.Field perms = perlin.getClass().getSuperclass().getDeclaredField("perms");
      perms.setAccessible(true);
      byte[] perm = (byte[]) perms.get(perlin);
      line("offsets " + offsets.getDouble(perlin) + " " + oy.getDouble(perlin) + " " + oz.getDouble(perlin));
      StringBuilder pb = new StringBuilder("perms");
      for (int i = 0; i < 16; i++) {
        pb.append(' ').append(perm[i] & 0xff);
      }
      line(pb.toString());
    } catch (Exception e) {
      line("offsets-failed " + e);
    }
    for (double[] p : points) {
      line("perlin " + p[0] + " " + p[1] + " " + p[2] + " " + hex(perlin.get(p[0], p[1], p[2])));
    }
    DensityVolume volume = new DensityVolume(2, 2, 2, 84, -64, 56, 4, 4, 4);
    DensityBuffer buffer = DensityBuffer.createUnpooled(volume.size());
    perlin.addToVolume(buffer, volume, 0.003, 0.005, 1.0F);
    for (int i = 0; i < volume.size(); i++) {
      line("perlinvol " + i + " " + hex(buffer.get(i)));
    }
    NormalNoise normal = lookup.lookupOrThrow(Registries.NOISE)
        .getOrThrow(Noises.TEMPERATURE).value();
    Noise stack = normal.create(new LegacyRandomSource(7L));
    for (double[] p : points) {
      line("normal " + p[0] + " " + p[1] + " " + p[2] + " " + hex(stack.get(p[0], p[1], p[2])));
    }
    DensityBuffer buffer2 = DensityBuffer.createUnpooled(volume.size());
    stack.addToVolume(buffer2, volume, 0.003, 0.005, 1.0F);
    for (int i = 0; i < volume.size(); i++) {
      line("normalvol " + i + " " + hex(buffer2.get(i)));
    }
  }

  static Climate.ParameterList<Holder<Biome>> freshList(HolderLookup.RegistryLookup<Biome> biomes) {
    return new MultiNoiseBiomeSourceParameterList(
            MultiNoiseBiomeSourceParameterList.Preset.OVERWORLD, biomes)
        .parameters();
  }

  /** The volume-sampled quantized target at one quart cell, from its chunk's volume buffers. */
  Climate.TargetPoint volTarget(RandomState randomState, int qx, int qy, int qz) {
    int cx = Math.floorDiv(qx, 4);
    int cz = Math.floorDiv(qz, 4);
    int[][] buffers = chunkBuffers(randomState, cx, cz);
    int lx = qx - cx * 4;
    int ly = qy + 16;
    int lz = qz - cz * 4;
    int index = ly + (lx + lz * 4) * 96;
    float[] f = new float[6];
    for (int a = 0; a < 6; a++) {
      f[a] = Float.intBitsToFloat(buffers[a][index]);
    }
    return Climate.target(f[0], f[1], f[2], f[3], f[4], f[5]);
  }

  /** Six axes as raw float bits (one row per axis) over the chunk's quart volume. */
  int[][] chunkBuffers(RandomState randomState, int chunkX, int chunkZ) {
    Climate.Sampler sampler = randomState.createClimateSampler(
        net.minecraft.world.level.levelgen.densityfunction.SamplerContext.builder().enableCaches().build());
    DensityVolume volume = new DensityVolume(4, 96, 4, chunkX * 16, -64, chunkZ * 16, 4, 4, 4);
    DensityBuffer[] buffers = new DensityBuffer[6];
    for (int i = 0; i < 6; i++) {
      buffers[i] = DensityBuffer.createUnpooled(volume.size());
    }
    sampler.temperature().sampleVolume(buffers[0], volume);
    sampler.humidity().sampleVolume(buffers[1], volume);
    sampler.continentalness().sampleVolume(buffers[2], volume);
    sampler.erosion().sampleVolume(buffers[3], volume);
    sampler.depth().sampleVolume(buffers[4], volume);
    sampler.weirdness().sampleVolume(buffers[5], volume);
    int[][] bits = new int[6][];
    for (int a = 0; a < 6; a++) {
      bits[a] = new int[volume.size()];
      for (int i = 0; i < volume.size(); i++) {
        bits[a][i] = Float.floatToRawIntBits(buffers[a].get(i));
      }
    }
    return bits;
  }

  /** Fills one chunk through a fresh biome source in the official order; prints the cells. */
  void fillChunk(RandomState randomState, HolderLookup.RegistryLookup<Biome> biomes, int chunkX, int chunkZ) {
    MultiNoiseBiomeSource source = MultiNoiseBiomeSource.createFromList(freshList(biomes));
    Climate.Sampler sampler = randomState.createClimateSampler(
        net.minecraft.world.level.levelgen.densityfunction.SamplerContext.builder().enableCaches().build());
    BiomeResolver resolver = source.createResolverForChunk(
        sampler, chunkX * 4, -16, chunkZ * 4, 4, 96, 4);
    for (int sectionY = -4; sectionY <= 19; sectionY++) {
      for (int x = 0; x < 4; x++) {
        for (int y = 0; y < 4; y++) {
          for (int z = 0; z < 4; z++) {
            int qx = chunkX * 4 + x;
            int qy = sectionY * 4 + y;
            int qz = chunkZ * 4 + z;
            Holder<Biome> biome = resolver.getNoiseBiome(qx, qy, qz);
            if ((qx == -17 && qy == 0 && qz == -10)
                || (qx == -14 && qy == 1 && qz == -31)
                || (qx == 21 && qz == 14 && (qy == -16 || qy == 5 || qy == 79 || qy == 0 || qy == -6 || qy == 4))) {
              line("fill " + qx + " " + qy + " " + qz + " " + name(biome));
            }
          }
        }
      }
    }
  }

  static String q(Climate.TargetPoint t) {
    return t.temperature() + " " + t.humidity() + " " + t.continentalness() + " " + t.erosion() + " "
        + t.depth() + " " + t.weirdness();
  }

  static String hex(float f) {
    return String.format(Locale.ROOT, "%08x", Float.floatToRawIntBits(f));
  }

  static String bits(float f) {
    return hex(f);
  }

  static String name(Holder<Biome> biome) {
    return biome.unwrapKey().orElseThrow().identifier().toString();
  }

  void line(String text) {
    out.append(text).append('\n');
  }
}
