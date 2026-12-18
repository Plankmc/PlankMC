// Plank's own probe of the block entities in the official structure templates: for every
// template block carrying NBT it creates the block entity on its template block state, loads
// the template NBT the way structure placement does (without the container loot seed override)
// and saves the entity's own state. The templates are the ones Plank's tables select (the jar
// holds a few templates no pool uses). Prints one K line per block entity kind: entry count
// and the FNV hash of the sorted "template pos canonical" lines (id, x, y and z removed from
// the saved compound), and one EX line per kind with its first saved compound when
// -Dexamples=true. -Dverbose=true adds one TB line per template and kind.

import java.lang.reflect.Field;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.TreeMap;

import net.minecraft.core.BlockPos;
import net.minecraft.nbt.CompoundTag;
import net.minecraft.resources.Identifier;
import net.minecraft.server.MinecraftServer;
import net.minecraft.world.level.block.entity.BlockEntity;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.levelgen.structure.templatesystem.StructureTemplate;
import net.minecraft.world.level.levelgen.structure.templatesystem.StructureTemplateManager;

public final class TemplateEntitiesProbe {
  /** Templates in the jar that Plank's world generation tables do not select. */
  private static final Set<String> UNSELECTED = Set.of(
      "minecraft:ancient_city/city_center/walls/bottom_right_corner",
      "minecraft:empty",
      "minecraft:village/decays/grass_11x13",
      "minecraft:village/decays/grass_16x16",
      "minecraft:village/decays/grass_9x9",
      "minecraft:village/snowy/streets/crossroad_01",
      "minecraft:village/snowy/zombie/streets/crossroad_01");

  @SuppressWarnings("unchecked")
  public static void main(final String[] args) throws Exception {
    Files.writeString(Path.of("eula.txt"), "eula=true\n");
    Files.writeString(
        Path.of("server.properties"),
        "level-seed=0\n"
            + "generate-structures=false\n"
            + "online-mode=false\n"
            + "server-port=0\n"
            + "spawn-protection=0\n"
            + "sync-chunk-writes=false\n");
    net.minecraft.server.Main.main(new String[] {"--nogui"});
    MinecraftServer server = findServer();
    while (!server.isReady()) Thread.sleep(200);
    StructureTemplateManager manager = server.getStructureTemplateManager();
    Field palettesField = StructureTemplate.class.getDeclaredField("palettes");
    palettesField.setAccessible(true);
    boolean examples = Boolean.getBoolean("examples");
    boolean verbose = Boolean.getBoolean("verbose");
    Map<String, String> firstExample = new TreeMap<>();
    Map<String, List<String>> all = new TreeMap<>();
    StringBuilder output = new StringBuilder();
    List<Identifier> ids = manager.listTemplates()
        .filter(id -> !UNSELECTED.contains(id.toString()))
        .sorted(Comparator.comparing(Identifier::toString))
        .toList();
    for (Identifier id : ids) {
      StructureTemplate template = manager.get(id).orElse(null);
      if (template == null) continue;
      List<StructureTemplate.Palette> palettes = (List<StructureTemplate.Palette>) palettesField.get(template);
      if (palettes.isEmpty()) continue;
      Map<String, List<String>> byKind = new TreeMap<>();
      for (StructureTemplate.StructureBlockInfo info : palettes.get(0).blocks()) {
        CompoundTag nbt = info.nbt();
        if (nbt == null) continue;
        String kind = nbt.getStringOr("id", "");
        if (kind.isEmpty()) continue;
        BlockPos pos = info.pos();
        BlockState state = info.state();
        BlockEntity entity = BlockEntity.loadStatic(pos, state, nbt.copy(), server.registryAccess());
        if (entity == null) {
          byKind.computeIfAbsent(kind, key -> new ArrayList<>())
              .add(id + " " + pos.getX() + " " + pos.getY() + " " + pos.getZ() + " FAILED");
          continue;
        }
        CompoundTag saved = entity.saveWithFullMetadata(server.registryAccess());
        saved.remove("x");
        saved.remove("y");
        saved.remove("z");
        String canonical = StructureGolden.canon(saved, false);
        String line = id + " " + pos.getX() + " " + pos.getY() + " " + pos.getZ() + " " + canonical;
        byKind.computeIfAbsent(kind, key -> new ArrayList<>()).add(line);
        all.computeIfAbsent(kind, key -> new ArrayList<>()).add(line);
        if (examples) firstExample.putIfAbsent(kind, canonical);
      }
      if (verbose) {
        for (var entry : byKind.entrySet()) {
          List<String> entries = entry.getValue();
          entries.sort(null);
          String hash = Long.toUnsignedString(StructureGolden.fnv(String.join("\n", entries)));
          output.append("TB ").append(id).append(' ').append(entry.getKey()).append(' ')
              .append(entries.size()).append(' ').append(hash).append('\n');
        }
      }
    }
    for (var entry : all.entrySet()) {
      List<String> entries = entry.getValue();
      entries.sort(null);
      String hash = Long.toUnsignedString(StructureGolden.fnv(String.join("\n", entries)));
      output.append("K ").append(entry.getKey()).append(' ').append(entries.size()).append(' ')
          .append(hash).append('\n');
    }
    if (examples) {
      for (var entry : firstExample.entrySet()) {
        output.append("EX ").append(entry.getKey()).append(' ').append(entry.getValue()).append('\n');
      }
    }
    Files.writeString(Path.of(args[0]), output.toString());
    Runtime.getRuntime().halt(0);
  }

  private static MinecraftServer findServer() throws Exception {
    for (int attempt = 0; attempt < 600; attempt++) {
      for (Thread thread : Thread.getAllStackTraces().keySet()) {
        if (!thread.getName().equals("Server thread")) continue;
        Field holderField = Thread.class.getDeclaredField("holder");
        holderField.setAccessible(true);
        Object holder = holderField.get(thread);
        Field taskField = holder.getClass().getDeclaredField("task");
        taskField.setAccessible(true);
        Object task = taskField.get(holder);
        for (Field field : task.getClass().getDeclaredFields()) {
          field.setAccessible(true);
          Object value = field.get(task);
          if (value instanceof java.util.concurrent.atomic.AtomicReference<?> ref
              && ref.get() instanceof MinecraftServer server) {
            return server;
          }
        }
      }
      Thread.sleep(100);
    }
    throw new IllegalStateException("server thread not found");
  }
}
