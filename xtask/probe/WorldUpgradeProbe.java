// Plank's world-upgrade probe (MV-D). It applies the official data fixers to every record of
// a saved world and writes the fixed tree to another folder, so a test can compare Plank's
// upgrader with the official one, key by key, without starting a server or letting anything
// tick.
//
// It is Plank's own code: it only calls the game's public API (DataFixers, DataFixTypes,
// RegionFile, NbtIo) and never copies game source.
//
//   java -cp <inner server jar>:<libraries...> WorldUpgradeProbe.java <world> <out>
//
// Every chunk, entity chunk, POI chunk, player, level and saved-data record goes through the
// same DataFixTypes and the same chunk context the server uses (`__context` with the
// dimension), from its stored DataVersion to 5136. Saved-data files the official fixer has no
// type for (paper:*, plank:*, ...) are copied unchanged, as the server leaves them alone.

import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Comparator;
import java.util.stream.Stream;

import com.mojang.datafixers.DataFixer;
import net.minecraft.SharedConstants;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.nbt.CompoundTag;
import net.minecraft.nbt.NbtAccounter;
import net.minecraft.nbt.NbtIo;
import net.minecraft.nbt.NbtUtils;
import net.minecraft.server.Bootstrap;
import net.minecraft.util.datafix.DataFixTypes;
import net.minecraft.util.datafix.DataFixers;
import net.minecraft.world.level.ChunkPos;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.chunk.storage.RegionFile;
import net.minecraft.world.level.chunk.storage.RegionStorageInfo;

public class WorldUpgradeProbe {
  static final int TARGET = 5136;
  static DataFixer FIXER;

  public static void main(String[] args) throws Exception {
    if (args.length != 2) {
      System.err.println("usage: WorldUpgradeProbe <world> <out>");
      System.exit(2);
    }
    SharedConstants.tryDetectVersion();
    Bootstrap.bootStrap();
    FIXER = DataFixers.getDataFixer();
    Path world = Path.of(args[0]);
    Path out = Path.of(args[1]);
    Files.createDirectories(out);
    try (Stream<Path> stream = Files.walk(world)) {
      for (Path file : stream.sorted(Comparator.naturalOrder()).toList()) {
        if (!Files.isRegularFile(file)) continue;
        String relative = world.relativize(file).toString().replace('\\', '/');
        if (relative.equals("level.dat")) {
          level(file, out.resolve(relative));
        } else if (relative.endsWith(".dat")
            && (relative.startsWith("players/") || relative.startsWith("playerdata/"))) {
          player(file, out.resolve(relative));
        } else if (relative.endsWith(".dat")
            && (relative.startsWith("data/") || relative.contains("/data/"))) {
          savedData(file, out.resolve(relative));
        } else if (relative.endsWith(".mca")) {
          region(file, out.resolve(relative), dimensionOf(relative));
        }
      }
    }
    System.out.println("WorldUpgradeProbe done");
  }

  /// The dimension id of a region file's folder: root is the overworld, otherwise
  /// `dimensions/<namespace>/<name>/...` is `<namespace>:<name>`.
  static String dimensionOf(String relative) {
    String[] parts = relative.split("/");
    for (int i = 0; i + 2 < parts.length; i++) {
      if (parts[i].equals("dimensions")) {
        return parts[i + 1] + ":" + parts[i + 2];
      }
    }
    return "minecraft:overworld";
  }

  static void level(Path file, Path out) throws IOException {
    CompoundTag tag = NbtIo.readCompressed(file, NbtAccounter.unlimitedHeap());
    int version = NbtUtils.getDataVersion(tag);
    CompoundTag fixed = DataFixTypes.LEVEL.updateToCurrentVersion(FIXER, tag, version);
    write(fixed, out);
  }

  static void player(Path file, Path out) throws IOException {
    CompoundTag tag = NbtIo.readCompressed(file, NbtAccounter.unlimitedHeap());
    int version = NbtUtils.getDataVersion(tag);
    CompoundTag fixed = DataFixTypes.PLAYER.updateToCurrentVersion(FIXER, tag, version);
    write(fixed, out);
  }

  static void savedData(Path file, Path out) throws IOException {
    String name = file.getFileName().toString();
    String path = file.toString().replace('\\', '/');
    DataFixTypes type = savedDataType(name, path);
    if (type == null) {
      // No official type: the server keeps the document as it is.
      Files.createDirectories(out.getParent());
      Files.copy(file, out, java.nio.file.StandardCopyOption.REPLACE_EXISTING);
      return;
    }
    CompoundTag tag = NbtIo.readCompressed(file, NbtAccounter.unlimitedHeap());
    int version = NbtUtils.getDataVersion(tag);
    CompoundTag fixed = type.updateToCurrentVersion(FIXER, tag, version);
    write(fixed, out);
  }

  /// The saved-data type of a stored document, by its file name (the id the server stores it
  /// under), or null when the official data has no such type.
  static DataFixTypes savedDataType(String name, String path) {
    if (name.startsWith("map_")) return DataFixTypes.SAVED_DATA_MAP_DATA;
    if (path.contains("/maps/") && name.equals("last_id.dat")) {
      return DataFixTypes.SAVED_DATA_MAP_INDEX;
    }
    if (name.startsWith("command_storage_")) {
      return DataFixTypes.SAVED_DATA_COMMAND_STORAGE;
    }
    if (name.startsWith("structure_feature_indices")) {
      return DataFixTypes.SAVED_DATA_STRUCTURE_FEATURE_INDICES;
    }
    return switch (name) {
      case "scoreboard.dat" -> DataFixTypes.SAVED_DATA_SCOREBOARD;
      case "raids.dat" -> DataFixTypes.SAVED_DATA_RAIDS;
      case "random_sequences.dat" -> DataFixTypes.SAVED_DATA_RANDOM_SEQUENCES;
      case "scheduled_events.dat" -> DataFixTypes.SAVED_DATA_SCHEDULED_EVENTS;
      case "weather.dat" -> DataFixTypes.SAVED_DATA_WEATHER;
      case "world_border.dat" -> DataFixTypes.SAVED_DATA_WORLD_BORDER;
      case "world_clocks.dat" -> DataFixTypes.SAVED_DATA_WORLD_CLOCKS;
      case "world_gen_settings.dat" -> DataFixTypes.SAVED_DATA_WORLD_GEN_SETTINGS;
      case "chunk_tickets.dat" -> DataFixTypes.SAVED_DATA_FORCED_CHUNKS;
      case "custom_boss_events.dat" -> DataFixTypes.SAVED_DATA_CUSTOM_BOSS_EVENTS;
      case "ender_dragon_fight.dat" -> DataFixTypes.SAVED_DATA_ENDER_DRAGON_FIGHT;
      case "game_rules.dat" -> DataFixTypes.SAVED_DATA_GAME_RULES;
      case "stopwatches.dat" -> DataFixTypes.SAVED_DATA_STOPWATCHES;
      case "wandering_trader.dat" -> DataFixTypes.SAVED_DATA_WANDERING_TRADER;
      default -> null;
    };
  }

  /// Fixes one region file record by record: chunks (`region/`), entities (`entities/`) or
  /// POI sections (`poi/`), chosen by the folder name.
  static void region(Path file, Path out, String dimension) throws IOException {
    String folder = file.getParent().getFileName().toString();
    DataFixTypes type = switch (folder) {
      case "region" -> DataFixTypes.CHUNK;
      case "entities" -> DataFixTypes.ENTITY_CHUNK;
      case "poi" -> DataFixTypes.POI_CHUNK;
      default -> throw new IllegalArgumentException("unknown region folder " + folder);
    };
    RegionStorageInfo info = new RegionStorageInfo("world", Level.OVERWORLD, folder);
    Files.createDirectories(out.getParent());
    try (RegionFile in = new RegionFile(info, file, file.getParent(), false);
        RegionFile outRegion = new RegionFile(info, out, out.getParent(), false)) {
      CompoundTag context = new CompoundTag();
      context.putString("dimension", dimension);
      for (int x = 0; x < 32; x++) {
        for (int z = 0; z < 32; z++) {
          ChunkPos pos = new ChunkPos(x, z);
          CompoundTag tag;
          try (DataInputStream stream = in.getChunkDataInputStream(pos)) {
            if (stream == null) continue;
            tag = NbtIo.read(stream);
          }
          int version = NbtUtils.getDataVersion(tag);
          tag.put("__context", context.copy());
          CompoundTag fixed = type.update(FIXER, tag, version, TARGET);
          fixed.remove("__context");
          NbtUtils.addDataVersion(fixed, TARGET);
          try (DataOutputStream stream = outRegion.getChunkDataOutputStream(pos)) {
            NbtIo.write(fixed, stream);
          }
        }
      }
      outRegion.flush();
    }
  }

  static void write(CompoundTag tag, Path out) throws IOException {
    Files.createDirectories(out.getParent());
    NbtIo.writeCompressed(tag, out);
  }
}
