import net.minecraft.core.Holder;
import net.minecraft.world.level.biome.Biome;
import net.minecraft.world.level.chunk.ChunkAccess;

/** The stored biome of a chunk at a block position, for 26.4. */
final class ChunkBiomes {
  static Holder<Biome> at(final ChunkAccess chunk, final int x, final int y, final int z) {
    return chunk.getBiome(x, y, z);
  }
}
