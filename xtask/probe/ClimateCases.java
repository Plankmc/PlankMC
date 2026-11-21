// Plank's climate probe (M9b design D36). It bootstraps the vanilla server's registries and asks
// the game for the numbers Plank's climate port must reproduce bit for bit: the temperature
// noises, the height-adjusted temperature and precipitation of a few biomes, the frozen
// temperature modifier and the fuzzy biome zoom. It prints them as text; Plank's
// `environment` module is tested against the output, which is committed as
// `tests/fixtures/26.3/m9b/climate_cases.txt`. It is Plank's own code: it calls the game, it does
// not contain or copy it (like the data probe, ADR 0013).
//
// `cargo xtask extract-data` runs it next to the data probe, in an `eclipse-temurin:25-jdk`
// container against the cached server jar (the inner jar under `versions/` plus the bundler's
// `libraries/`):
//
//   java -cp <inner jar>:<libraries...> ClimateCases.java <out.txt>
//
// `xtask/src/probe.rs` checks the output's shape and stages it as
// `target/fixture-staging/m9b/climate/climate_cases.txt`.
//
// Output (one record per line, `#` lines are comments; the header documents every record).
// Floats are printed as their IEEE 754 bits (8 hex digits), doubles in Java's shortest decimal
// form that reads back to the same double.

import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.lang.reflect.RecordComponent;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.IdentityHashMap;
import java.util.Locale;
import java.util.Map;
import java.util.Random;

import net.minecraft.SharedConstants;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Holder;
import net.minecraft.core.HolderLookup;
import net.minecraft.core.registries.Registries;
import net.minecraft.data.registries.VanillaRegistries;
import net.minecraft.resources.ResourceKey;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.level.biome.Biome;
import net.minecraft.world.level.biome.BiomeManager;
import net.minecraft.world.level.biome.Biomes;
import net.minecraft.world.level.levelgen.synth.Noise;
import net.minecraft.world.level.levelgen.synth.NoiseStack;

public final class ClimateCases {
  /** The biomes of the temperature rows, in output order. */
  @SuppressWarnings("unchecked")
  static final ResourceKey<Biome>[] BIOMES = new ResourceKey[] {
    Biomes.PLAINS, Biomes.WINDSWEPT_HILLS, Biomes.TAIGA, Biomes.SNOWY_PLAINS,
    Biomes.FROZEN_OCEAN, Biomes.DEEP_FROZEN_OCEAN, Biomes.DESERT,
  };

  /** Block columns of the temperature rows (x, z). */
  static final int[][] COLUMNS = {
    {0, 0}, {5, -8}, {-37, 23}, {-1000, 999}, {123, -517}, {64, 64}, {-9, -1}, {29999, -30017},
  };

  /** Sea levels and the heights of their temperature rows (around each snow level, sea + 17). */
  static final int[] SEA_LEVELS = {63, -63};
  static final int[][] HEIGHTS = {
    {-64, 63, 80, 81, 100, 120, 140, 160, 200, 319},
    {-64, -63, -46, -45, -20, 0, 40, 80, 160, 319},
  };

  /** Block coordinates of the simplex sample grids (scaled per noise). */
  static final int[] GRID = {-301, -64, -17, -3, 0, 5, 42, 777};

  /** World seeds of the zoom grids (the zoom uses their SHA-256 hash, `obfuscateSeed`). */
  static final long[] ZOOM_SEEDS = {0L, 8008135L, -4172144997902289642L};

  final StringBuilder out = new StringBuilder(1 << 16);

  public static void main(String[] args) throws Exception {
    if (args.length != 1) {
      System.err.println("usage: ClimateCases <out.txt>");
      System.exit(2);
    }
    SharedConstants.tryDetectVersion();
    Bootstrap.bootStrap();
    ClimateCases cases = new ClimateCases();
    cases.run();
    Files.writeString(Path.of(args[0]), cases.out, StandardCharsets.UTF_8);
  }

  void run() throws Exception {
    line("# Plank climate cases (M9b design D36): xtask/probe/ClimateCases.java run against the");
    line("# official server jar. Floats are IEEE 754 bits (8 hex digits); doubles are Java's shortest");
    line("# round-trip decimal form. Records:");
    line("#   version NAME");
    line("#   biome NAME BASE_TEMPERATURE MODIFIER HAS_PRECIPITATION   (none|frozen, true|false)");
    line("#   layer 3456 INDEX FREQUENCY AMPLITUDE   (the layers of the frozen-temperature stack)");
    line("#   simplex SEED X Y VALUE [L0 L1 L2]   Noise.get(x, y) of the temperature noise (1234),");
    line("#     the biome-info noise (2345) or the frozen-temperature stack (3456, followed by each");
    line("#     layer's own value at (x * frequency, y * frequency))");
    line("#   columns X:Z ...   the block columns of the temp records, in order");
    line("#   temp BIOME SEA_LEVEL Y T:P ...   per column the height-adjusted temperature and the");
    line("#     precipitation (n none, r rain, s snow) at (x, Y, z) with that sea level");
    line("#   frozen BASE X0 Z0 STEP COLS ROWS   then ROWS lines of COLS characters: the frozen");
    line("#     modifier of BASE at (X0 + STEP * col, Z0 + STEP * row): 'x' 0.2, '.' BASE");
    line("#   zoom SEED HASHED X0 Y Z0 COLS ROWS   then ROWS lines of COLS digits: the quart cell");
    line("#     BiomeManager.getBiome picks at (X0 + col, Y, Z0 + row) for the hashed seed, relative");
    line("#     to ((x - 2) >> 2, (y - 2) >> 2, (z - 2) >> 2): 4 * dx + 2 * dy + dz");
    line("version " + SharedConstants.getCurrentVersion().name());

    HolderLookup.Provider lookup = VanillaRegistries.createWorldLookup();
    Biome[] biomes = new Biome[BIOMES.length];
    for (int i = 0; i < BIOMES.length; i++) {
      biomes[i] = lookup.lookupOrThrow(Registries.BIOME).getOrThrow(BIOMES[i]).value();
      Object climate = field(Biome.class, "climateSettings").get(biomes[i]);
      Biome.TemperatureModifier modifier =
          (Biome.TemperatureModifier) component(climate, "temperatureModifier");
      line("biome " + name(BIOMES[i]) + " " + bits(biomes[i].getBaseTemperature()) + " "
          + modifier.getSerializedName() + " " + biomes[i].hasPrecipitation());
    }

    simplex();
    temperatures(biomes);
    frozen(0.5f, -64, -64, 2, 64, 64);
    frozen(0.5f, 1000000, -2000000, 3, 32, 32);
    for (long seed : ZOOM_SEEDS) {
      zoom(biomes[0], seed, -8, 70, -8, 24, 24);
      zoom(biomes[0], seed, -8, -63, -8, 24, 24);
    }
  }

  // -------------------------------------------------------------------------------------------

  @SuppressWarnings("removal") // BIOME_INFO_NOISE is marked for removal but the game reads it.
  void simplex() throws Exception {
    Noise temperature = (Noise) field(Biome.class, "TEMPERATURE_NOISE").get(null);
    Noise info = Biome.BIOME_INFO_NOISE;
    NoiseStack frozen = (NoiseStack) Biome.FROZEN_TEMPERATURE_NOISE;
    Object[] layers = (Object[]) field(NoiseStack.class, "layers").get(frozen);
    double[] frequencies = new double[layers.length];
    float[] amplitudes = new float[layers.length];
    for (int i = 0; i < layers.length; i++) {
      frequencies[i] = (Double) component(layers[i], "frequency");
      amplitudes[i] = (Float) component(layers[i], "amplitude");
      line("layer 3456 " + i + " " + frequencies[i] + " " + bits(amplitudes[i]));
    }

    Random random = new Random(20261121L);
    // The temperature noise is read at (x / 8f, z / 8f), widened from float.
    for (int x : GRID) {
      for (int z : GRID) {
        sample("1234", temperature, x / 8.0F, z / 8.0F);
      }
    }
    randomSamples("1234", temperature, random);
    // The frozen modifier reads the biome-info noise at (0.2 x, 0.2 z) and (0.09 x, 0.09 z).
    for (int x : GRID) {
      for (int z : GRID) {
        sample("2345", info, x * 0.2, z * 0.2);
      }
    }
    for (int i = 0; i < 4; i++) {
      sample("2345", info, GRID[i * 2] * 0.09, GRID[i * 2 + 1] * 0.09);
    }
    randomSamples("2345", info, random);
    // ... and the stack at (0.05 x, 0.05 z).
    for (int x : GRID) {
      for (int z : GRID) {
        stackSample(frozen, frequencies, x * 0.05, z * 0.05);
      }
    }
    for (int i = 0; i < 16; i++) {
      double[] xy = randomPoint(random, i);
      stackSample(frozen, frequencies, xy[0], xy[1]);
    }
  }

  void sample(String seed, Noise noise, double x, double y) {
    line("simplex " + seed + " " + x + " " + y + " " + bits(noise.get(x, y)));
  }

  void randomSamples(String seed, Noise noise, Random random) {
    for (int i = 0; i < 16; i++) {
      double[] xy = randomPoint(random, i);
      sample(seed, noise, xy[0], xy[1]);
    }
  }

  /** A random point; its magnitude grows with `i` (below 4, then 1000, then 10^6). */
  static double[] randomPoint(Random random, int i) {
    double scale = i < 6 ? 4 : i < 12 ? 1000 : 1000000;
    return new double[] {(random.nextDouble() * 2 - 1) * scale, (random.nextDouble() * 2 - 1) * scale};
  }

  void stackSample(NoiseStack stack, double[] frequencies, double x, double y) {
    StringBuilder b = new StringBuilder("simplex 3456 ");
    b.append(x).append(' ').append(y).append(' ').append(bits(stack.get(x, y)));
    for (int i = 0; i < frequencies.length; i++) {
      b.append(' ').append(bits(stack.getLayer(i).get(x * frequencies[i], y * frequencies[i])));
    }
    line(b.toString());
  }

  // -------------------------------------------------------------------------------------------

  void temperatures(Biome[] biomes) throws Exception {
    StringBuilder header = new StringBuilder("columns");
    for (int[] column : COLUMNS) {
      header.append(' ').append(column[0]).append(':').append(column[1]);
    }
    line(header.toString());
    Method adjusted = Biome.class.getDeclaredMethod("getHeightAdjustedTemperature", BlockPos.class, int.class);
    adjusted.setAccessible(true);
    for (int b = 0; b < biomes.length; b++) {
      for (int s = 0; s < SEA_LEVELS.length; s++) {
        int sea = SEA_LEVELS[s];
        for (int y : HEIGHTS[s]) {
          StringBuilder row = new StringBuilder("temp ");
          row.append(name(BIOMES[b])).append(' ').append(sea).append(' ').append(y);
          for (int[] column : COLUMNS) {
            BlockPos pos = new BlockPos(column[0], y, column[1]);
            float t = (Float) adjusted.invoke(biomes[b], pos, sea);
            String p = switch (biomes[b].getPrecipitationAt(pos, sea)) {
              case NONE -> "n";
              case RAIN -> "r";
              case SNOW -> "s";
            };
            row.append(' ').append(bits(t)).append(':').append(p);
          }
          line(row.toString());
        }
      }
    }
  }

  void frozen(float base, int x0, int z0, int step, int cols, int rows) {
    line("frozen " + bits(base) + " " + x0 + " " + z0 + " " + step + " " + cols + " " + rows);
    for (int row = 0; row < rows; row++) {
      StringBuilder b = new StringBuilder(cols);
      for (int col = 0; col < cols; col++) {
        BlockPos pos = new BlockPos(x0 + step * col, 64, z0 + step * row);
        float t = Biome.TemperatureModifier.FROZEN.modifyTemperature(pos, base);
        if (Float.floatToRawIntBits(t) == Float.floatToRawIntBits(0.2F)) {
          b.append('x');
        } else if (Float.floatToRawIntBits(t) == Float.floatToRawIntBits(base)) {
          b.append('.');
        } else {
          throw new IllegalStateException("frozen modifier gave " + t + " at " + pos);
        }
      }
      line(b.toString());
    }
  }

  /** One zoom grid; `biome` is the value of every (distinct) cell holder. */
  void zoom(Biome biome, long seed, int x0, int y, int z0, int cols, int rows) {
    long hashed = BiomeManager.obfuscateSeed(seed);
    // Each quart cell is a distinct holder; the map tells which cell the zoom picked.
    Map<Holder<Biome>, int[]> cells = new IdentityHashMap<>();
    BiomeManager manager = new BiomeManager((qx, qy, qz) -> {
      Holder<Biome> holder = Holder.direct(biome);
      cells.put(holder, new int[] {qx, qy, qz});
      return holder;
    }, hashed);
    line("zoom " + seed + " " + hashed + " " + x0 + " " + y + " " + z0 + " " + cols + " " + rows);
    for (int row = 0; row < rows; row++) {
      StringBuilder b = new StringBuilder(cols);
      for (int col = 0; col < cols; col++) {
        int x = x0 + col;
        int z = z0 + row;
        int[] cell = cells.get(manager.getBiome(x, y, z));
        int dx = cell[0] - ((x - 2) >> 2);
        int dy = cell[1] - ((y - 2) >> 2);
        int dz = cell[2] - ((z - 2) >> 2);
        if ((dx | dy | dz) >>> 1 != 0) {
          throw new IllegalStateException("zoom picked a far cell at " + x + " " + y + " " + z);
        }
        b.append((char) ('0' + 4 * dx + 2 * dy + dz));
      }
      line(b.toString());
    }
  }

  // -------------------------------------------------------------------------------------------

  void line(String text) {
    out.append(text).append('\n');
  }

  static String bits(float value) {
    return String.format(Locale.ROOT, "%08x", Float.floatToRawIntBits(value));
  }

  static String name(ResourceKey<Biome> key) {
    return key.identifier().getPath();
  }

  static Field field(Class<?> owner, String name) throws NoSuchFieldException {
    Field field = owner.getDeclaredField(name);
    field.setAccessible(true);
    return field;
  }

  /** A record component's value, read through its accessor. */
  static Object component(Object record, String name) throws Exception {
    for (RecordComponent component : record.getClass().getRecordComponents()) {
      if (component.getName().equals(name)) {
        Method accessor = component.getAccessor();
        accessor.setAccessible(true);
        return accessor.invoke(record);
      }
    }
    throw new NoSuchFieldException(record.getClass().getName() + "." + name);
  }
}
