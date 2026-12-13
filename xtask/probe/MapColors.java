// Plank's map colour probe. It bootstraps the vanilla server's registries and asks the game for
// the map colour of every block state (`BlockState.getMapColor`, the colour map items paint
// with), printing them in block-state id order. Plank's `map` module reads the result through a
// generated table; the output is committed as `data/26.3/map_colors.json`. It is Plank's own
// code: it calls the game, it does not contain or copy it (like the data probe, ADR 0013).
//
// `cargo xtask extract-data` runs it next to the data probe, in an `eclipse-temurin:25-jdk`
// container against the cached server jar (the inner jar under `versions/` plus the bundler's
// `libraries/`):
//
//   java -cp <inner jar>:<libraries...> MapColors.java <out.txt>
//
// Output: one line per block, `block <name> <first state id> <colour ids...>` (the colours of its
// states in state order), then `states <count>`. Colour ids are the vanilla `MapColor` ids
// (0..63); `xtask/src/probe.rs` checks that the blocks cover every state exactly once and writes
// the flat per-state array as JSON.

import java.lang.reflect.InvocationHandler;
import java.lang.reflect.Method;
import java.lang.reflect.Proxy;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;

import net.minecraft.SharedConstants;
import net.minecraft.core.BlockPos;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.level.BlockGetter;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.material.Fluids;

public final class MapColors {
  /** An empty block getter at the origin: air and no fluid. Map colours do not read a level. */
  static final BlockGetter LEVEL = (BlockGetter) Proxy.newProxyInstance(
      MapColors.class.getClassLoader(), new Class<?>[] {BlockGetter.class}, new Empty());

  static final class Empty implements InvocationHandler {
    @Override
    public Object invoke(Object proxy, Method method, Object[] args) {
      return switch (method.getName()) {
        case "hashCode" -> System.identityHashCode(proxy);
        case "equals" -> proxy == args[0];
        case "toString" -> "MapColors.Empty";
        case "getBlockState" -> Blocks.AIR.defaultBlockState();
        case "getFluidState" -> Fluids.EMPTY.defaultFluidState();
        case "getBlockEntity" -> null;
        case "getHeight" -> 0;
        default -> method.getReturnType() == boolean.class ? false
            : method.getReturnType() == int.class ? 0 : null;
      };
    }
  }

  public static void main(String[] args) throws Exception {
    if (args.length != 1) {
      System.err.println("usage: MapColors <out.txt>");
      System.exit(2);
    }
    SharedConstants.tryDetectVersion();
    Bootstrap.bootStrap();
    StringBuilder out = new StringBuilder(1 << 18);
    int states = 0;
    for (int id = 0; id < Block.BLOCK_STATE_REGISTRY.size(); id++) {
      BlockState state = Block.BLOCK_STATE_REGISTRY.byId(id);
      if (state == null) throw new IllegalStateException("no state with id " + id);
      int colour = state.getMapColor(LEVEL, BlockPos.ZERO).id;
      if (id > 0 && state.getBlock() == Block.BLOCK_STATE_REGISTRY.byId(id - 1).getBlock()) {
        out.append(' ').append(colour);
      } else {
        if (id > 0) out.append('\n');
        out.append("block ").append(blockName(state)).append(' ').append(id).append(' ').append(colour);
      }
      states++;
    }
    out.append("\nstates ").append(states).append('\n');
    Files.writeString(Path.of(args[0]), out, StandardCharsets.UTF_8);
  }

  static String blockName(BlockState state) {
    return net.minecraft.core.registries.BuiltInRegistries.BLOCK.getKey(state.getBlock()).toString();
  }
}
