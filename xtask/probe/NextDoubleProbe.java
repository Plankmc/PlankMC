// Plank's nextDouble probe: prints the first nextDouble values of the two bit random sources
// and the perlin offsets drawn from one of them, so a run against the official jar and a run
// against the Paper jar can be compared line by line. It is Plank's own code: it calls the
// game, it does not contain or copy it.
//
//   java -cp <server jar>:<libraries...> NextDoubleProbe.java <out.txt>

import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;

import net.minecraft.SharedConstants;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.level.levelgen.LegacyRandomSource;
import net.minecraft.world.level.levelgen.XoroshiroRandomSource;
import net.minecraft.world.level.levelgen.synth.PerlinNoise;

public final class NextDoubleProbe {
  public static void main(String[] args) throws Exception {
    if (args.length != 1) {
      System.err.println("usage: NextDoubleProbe <out.txt>");
      System.exit(2);
    }
    SharedConstants.tryDetectVersion();
    Bootstrap.bootStrap();
    StringBuilder out = new StringBuilder();
    LegacyRandomSource legacy = new LegacyRandomSource(42L);
    for (int i = 0; i < 3; i++) {
      out.append("legacy ").append(i).append(' ').append(legacy.nextDouble()).append('\n');
    }
    XoroshiroRandomSource xoro = new XoroshiroRandomSource(42L);
    for (int i = 0; i < 3; i++) {
      out.append("xoro ").append(i).append(' ').append(xoro.nextDouble()).append('\n');
    }
    PerlinNoise perlin = new PerlinNoise(new LegacyRandomSource(42L));
    out.append("perlin ").append(perlin.get(0.0, 0.0, 0.0)).append('\n');
    Files.writeString(Path.of(args[0]), out, StandardCharsets.UTF_8);
  }
}
