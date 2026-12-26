// Plank's packet oracle: decodes recorded clientbound frames with the vanilla client's own
// protocol codecs and reports what the real client would reject.
//
// It is Plank's own code (the clean-room rule: only the official jar runs, none of its code is
// copied into the repository). `cargo xtask packet-oracle` downloads the 26.3 server jar from
// Mojang's manifest (SHA-1 verified), extracts the inner server jar and the bundled libraries,
// and runs this file in an `eclipse-temurin:25-jdk` container:
//
//   java -cp <server jar>:<libraries...> PacketOracle.java --in <frames dir> --out <report>
//
// Input: the `.frames` files written by the packet tap (`plank-net`, feature `packet-tap`):
// magic `PKTF`, one version byte, then records of one state byte (0 login, 1 configuration,
// 2 play), a big-endian length and the packet bytes (VarInt id followed by the body).
//
// Output: one JSON object per line and per (state, packet id) with the number of frames, the
// number of decode errors, the number of frames with leftover bytes (the vanilla client treats
// them as an error), the number of re-encode mismatches (a warning: some fields are written
// non-canonically) and the first failing example as hex.
//
// The game is bootstrapped exactly like the data probe: registries from the built-in vanilla
// pack (the registry access a client gets with the core known pack), default data components,
// then the clientbound protocol codecs of the login, configuration and play states.

import io.netty.buffer.ByteBuf;
import io.netty.buffer.Unpooled;
import java.io.BufferedInputStream;
import java.io.DataInputStream;
import java.io.EOFException;
import java.io.PrintWriter;
import java.lang.reflect.Field;
import java.lang.reflect.Modifier;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HexFormat;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;
import java.util.stream.Stream;
import net.minecraft.SharedConstants;
import net.minecraft.core.HolderLookup;
import net.minecraft.core.LayeredRegistryAccess;
import net.minecraft.core.Registry;
import net.minecraft.core.RegistryAccess;
import net.minecraft.core.component.DataComponentInitializers;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.data.registries.VanillaRegistries;
import net.minecraft.network.ProtocolInfo;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.network.codec.StreamCodec;
import net.minecraft.network.protocol.Packet;
import net.minecraft.network.protocol.configuration.ClientConfigurationPacketListener;
import net.minecraft.network.protocol.configuration.ConfigurationProtocols;
import net.minecraft.network.protocol.game.ClientGamePacketListener;
import net.minecraft.network.protocol.game.GameProtocols;
import net.minecraft.network.protocol.login.ClientLoginPacketListener;
import net.minecraft.network.protocol.login.LoginProtocols;
import net.minecraft.network.protocol.status.StatusProtocols;
import net.minecraft.network.syncher.EntityDataSerializer;
import net.minecraft.network.syncher.EntityDataSerializers;
import net.minecraft.resources.Identifier;
import net.minecraft.resources.RegistryDataLoader;
import net.minecraft.server.Bootstrap;
import net.minecraft.server.RegistryLayer;
import net.minecraft.server.packs.PackResources;
import net.minecraft.server.packs.PackType;
import net.minecraft.server.packs.repository.ServerPacksSource;
import net.minecraft.server.packs.resources.MultiPackResourceManager;
import net.minecraft.tags.TagLoader;

public final class PacketOracle {
  static final HexFormat HEX = HexFormat.of();
  static final int MAGIC = 0x504B5446; // "PKTF"
  static final int VERSION = 1;
  static final String[] STATES = {"login", "configuration", "play", "status"};

  /** Per (state, packet id) counters. */
  static final class Stat {
    final int state;
    final int id;
    String name = "";
    long count;
    long errors;
    long trailing;
    long warnings;
    String firstErrorHex;
    String firstError;
    String firstWarningHex;
    String firstWarning;

    Stat(final int state, final int id) {
      this.state = state;
      this.id = id;
    }

    void error(final byte[] frame, final String message) {
      this.errors++;
      if (this.firstError == null) {
        this.firstErrorHex = HEX.formatHex(frame);
        this.firstError = shorten(message);
      }
    }

    void trailing(final byte[] frame, final int left) {
      this.trailing++;
      error(frame, left + " bytes left over after decoding");
    }

    void warning(final byte[] frame, final String message) {
      this.warnings++;
      if (this.firstWarning == null) {
        this.firstWarningHex = HEX.formatHex(frame);
        this.firstWarning = shorten(message);
      }
    }

    static String shorten(final String text) {
      String flat = text == null ? "" : text.replaceAll("\\s+", " ").trim();
      return flat.length() > 300 ? flat.substring(0, 300) + "..." : flat;
    }
  }

  /** One protocol state's clientbound codec and the frames seen in it. */
  static final class StateCodec {
    final String name;
    final StreamCodec<ByteBuf, Packet> codec;
    final Map<Integer, Stat> stats = new TreeMap<>();

    @SuppressWarnings({"unchecked", "rawtypes"})
    StateCodec(final String name, final ProtocolInfo<?> info) {
      this.name = name;
      this.codec = (StreamCodec) info.codec();
    }

    Stat stat(final int id) {
      return this.stats.computeIfAbsent(id, key -> new Stat(Arrays.asList(STATES).indexOf(this.name), key));
    }
  }

  public static void main(final String[] args) throws Exception {
    Path in = null;
    Path out = null;
    boolean reencode = false;
    for (int i = 0; i < args.length; i++) {
      switch (args[i]) {
        case "--in" -> in = Path.of(args[++i]);
        case "--out" -> out = Path.of(args[++i]);
        case "--reencode" -> reencode = true;
        default -> {
          System.err.println("unknown argument " + args[i]);
          usage();
        }
      }
    }
    if (in == null || out == null) {
      usage();
    }

    SharedConstants.tryDetectVersion();
    Bootstrap.bootStrap();
    // Item stacks need their default components, bound against the world registries (the
    // generator's component report builds them the same way).
    BuiltInRegistries.DATA_COMPONENT_INITIALIZERS
        .build(VanillaRegistries.createWorldLookup())
        .forEach(DataComponentInitializers.PendingComponents::apply);
    RegistryAccess registries = loadClientRegistries();

    List<StateCodec> codecs = new ArrayList<>();
    codecs.add(new StateCodec("login", LoginProtocols.CLIENTBOUND));
    codecs.add(new StateCodec("configuration", ConfigurationProtocols.CLIENTBOUND));
    codecs.add(new StateCodec("play", GameProtocols.CLIENTBOUND_TEMPLATE.bind(RegistryFriendlyByteBuf.decorator(registries))));
    codecs.add(new StateCodec("status", StatusProtocols.CLIENTBOUND));
    dumpRegistries(out);

    List<Path> files = new ArrayList<>();
    try (var stream = Files.list(in)) {
      stream.filter(p -> p.getFileName().toString().endsWith(".frames")).sorted().forEach(files::add);
    }
    if (files.isEmpty()) {
      System.err.println("no .frames files in " + in);
      System.exit(3);
    }
    long records = 0;
    for (Path file : files) {
      records += read(file, codecs, reencode);
    }

    try (PrintWriter writer = new PrintWriter(Files.newBufferedWriter(out, StandardCharsets.UTF_8))) {
      for (StateCodec codec : codecs) {
        for (Stat stat : codec.stats.values()) {
          writer.println(json(stat));
        }
      }
    }
    long errors = 0;
    long warnings = 0;
    for (StateCodec codec : codecs) {
      for (Stat stat : codec.stats.values()) {
        errors += stat.errors;
        warnings += stat.warnings;
      }
    }
    System.err.printf(
        "oracle: %d frames in %d files, %d packet ids, %d decode errors, %d re-encode warnings%n",
        records, files.size(), codecs.stream().mapToInt(c -> c.stats.size()).sum(), errors, warnings);
  }

  static void usage() {
    System.err.println("usage: PacketOracle --in <frames dir> --out <report.jsonl> [--reencode]");
    System.exit(2);
  }

  /**
   * The registry access a client has after configuration: the static registries plus the
   * synchronized registries loaded from the vanilla pack (the core known pack).
   */
  static RegistryAccess loadClientRegistries() {
    MultiPackResourceManager resources =
        new MultiPackResourceManager(
            PackType.SERVER_DATA,
            List.<PackResources>of(ServerPacksSource.createVanillaPackSource().fullResources()));
    LayeredRegistryAccess<RegistryLayer> layers = RegistryLayer.createRegistryAccess();
    List<Registry.PendingTags<?>> staticTags =
        TagLoader.loadTagsForExistingRegistries(resources, layers.getLayer(RegistryLayer.STATIC));
    List<HolderLookup.RegistryLookup<?>> context =
        TagLoader.buildUpdatedLookups(layers.getAccessForLoading(RegistryLayer.WORLD), staticTags);
    RegistryAccess.Frozen loaded =
        RegistryDataLoader.load(
                resources, context, RegistryDataLoader.SYNCHRONIZED_REGISTRIES, Runnable::run)
            .join();
    staticTags.forEach(Registry.PendingTags::apply);
    return new RegistryAccess.ImmutableRegistryAccess(
            Stream.concat(
                layers.getLayer(RegistryLayer.STATIC).registries(), loaded.registries()))
        .freeze();
  }

  /**
   * Writes the ids of the registries whose ordinals Plank hard-codes to `registry_ids.txt`
   * next to the report, so the oracle settles them against the real jar.
   */
  static void dumpRegistries(final Path report) throws Exception {
    String[] names = {
      "minecraft:particle_type",
      "minecraft:slot_display",
      "minecraft:recipe_display",
      "minecraft:command_argument_type",
      "minecraft:debug_subscription",
      "minecraft:number_format_type",
      "minecraft:painting_variant",
      "minecraft:world_clock"
    };
    StringBuilder text = new StringBuilder();
    for (String name : names) {
      Registry<?> found = BuiltInRegistries.REGISTRY.getValue(Identifier.parse(name));
      if (found == null) {
        text.append(name).append("\tmissing\n");
        continue;
      }
      @SuppressWarnings("unchecked")
      Registry<Object> registry = (Registry<Object>) found;
      for (var entry : registry.entrySet()) {
        text.append(name)
            .append('\t')
            .append(registry.getId(entry.getValue()))
            .append('\t')
            .append(entry.getKey().identifier())
            .append('\n');
      }
    }
    // The synched entity data serializers are not a registry: a plain identity map. Read
    // every named constant's assigned id.
    for (Field field : EntityDataSerializers.class.getDeclaredFields()) {
      if (!Modifier.isStatic(field.getModifiers())
          || !EntityDataSerializer.class.isAssignableFrom(field.getType())) {
        continue;
      }
      field.setAccessible(true);
      EntityDataSerializer<?> serializer = (EntityDataSerializer<?>) field.get(null);
      text.append("minecraft:entity_data_serializer")
          .append('\t')
          .append(EntityDataSerializers.getSerializedId(serializer))
          .append('\t')
          .append(field.getName())
          .append('\n');
    }
    Files.writeString(report.resolveSibling("registry_ids.txt"), text, StandardCharsets.UTF_8);
  }

  /** Reads one tap file, decoding every record. Returns the number of records. */
  static long read(final Path file, final List<StateCodec> codecs, final boolean reencode) throws Exception {
    long records = 0;
    try (DataInputStream data = new DataInputStream(new BufferedInputStream(Files.newInputStream(file)))) {
      if (data.readInt() != MAGIC) {
        System.err.println(file + ": not a packet tap file");
        return 0;
      }
      int version = data.readUnsignedByte();
      if (version != VERSION) {
        System.err.println(file + ": tap format version " + version + ", expected " + VERSION);
        return 0;
      }
      while (true) {
        int state = data.read();
        if (state < 0) {
          break;
        }
        if (state >= codecs.size()) {
          throw new IllegalStateException(file + ": unknown state " + state);
        }
        int length = data.readInt();
        byte[] frame = data.readNBytes(length);
        if (frame.length != length) {
          throw new EOFException(file + ": truncated record");
        }
        decode(codecs.get(state), frame, reencode);
        records++;
      }
    }
    return records;
  }

  /** Decodes one packet (id + body) with the state's codec and counts the outcome. */
  static void decode(final StateCodec codec, final byte[] frame, final boolean reencode) {
    int[] position = {0};
    int id = readVarInt(frame, position);
    Stat stat = codec.stat(id);
    stat.count++;
    ByteBuf buf = Unpooled.wrappedBuffer(frame);
    Packet packet;
    try {
      packet = codec.codec.decode(buf);
    } catch (Throwable error) {
      stat.error(frame, describe(error));
      return;
    }
    if (buf.isReadable()) {
      stat.trailing(frame, buf.readableBytes());
      return;
    }
    try {
      String name = packet.type().toString();
      if (!name.isEmpty()) {
        stat.name = name;
      }
    } catch (Throwable ignored) {
      // The name is only diagnostic.
    }
    if (!reencode) {
      return;
    }
    try {
      ByteBuf out = Unpooled.buffer();
      codec.codec.encode(out, packet);
      byte[] encoded = new byte[out.readableBytes()];
      out.getBytes(out.readerIndex(), encoded);
      if (!Arrays.equals(encoded, frame)) {
        stat.warning(frame, "re-encode differs: " + difference(frame, encoded));
      }
    } catch (Throwable error) {
      stat.warning(frame, "re-encode failed: " + describe(error));
    }
  }

  /** Where two encodings differ, with a few bytes of context from each. */
  static String difference(final byte[] plank, final byte[] vanilla) {
    int at = 0;
    int shared = Math.min(plank.length, vanilla.length);
    while (at < shared && plank[at] == vanilla[at]) {
      at++;
    }
    int end = Math.min(at + 8, Math.max(plank.length, vanilla.length));
    String around = at + " (plank " + hex(plank, at, end) + ", vanilla " + hex(vanilla, at, end) + ")";
    if (plank.length != vanilla.length) {
      around += ", lengths " + plank.length + " vs " + vanilla.length;
    }
    return around;
  }

  static String hex(final byte[] bytes, final int from, final int to) {
    if (from >= bytes.length) {
      return "";
    }
    return HEX.formatHex(Arrays.copyOfRange(bytes, from, Math.min(to, bytes.length)));
  }

  static String describe(final Throwable error) {
    Throwable root = error;
    StringBuilder text = new StringBuilder(root.getClass().getName());
    if (root.getMessage() != null) {
      text.append(": ").append(root.getMessage());
    }
    Throwable cause = root.getCause();
    while (cause != null && cause != root) {
      text.append(" <- ").append(cause.getClass().getSimpleName());
      if (cause.getMessage() != null) {
        text.append(": ").append(cause.getMessage());
      }
      root = cause;
      cause = cause.getCause();
    }
    return text.toString();
  }

  static int readVarInt(final byte[] bytes, final int[] position) {
    int value = 0;
    int shift = 0;
    while (true) {
      if (position[0] >= bytes.length || shift > 35) {
        return -1;
      }
      byte b = bytes[position[0]++];
      value |= (b & 0x7F) << shift;
      if ((b & 0x80) == 0) {
        return value;
      }
      shift += 7;
    }
  }

  static String json(final Stat stat) {
    StringBuilder out = new StringBuilder(200);
    out.append("{\"state\":\"").append(STATES[stat.state]).append('"');
    out.append(",\"id\":").append(stat.id);
    out.append(",\"packet\":\"").append(escape(stat.name)).append('"');
    out.append(",\"count\":").append(stat.count);
    out.append(",\"errors\":").append(stat.errors);
    out.append(",\"trailing\":").append(stat.trailing);
    out.append(",\"warnings\":").append(stat.warnings);
    out.append(",\"first_error\":").append(example(stat.firstErrorHex, stat.firstError));
    out.append(",\"first_warning\":").append(example(stat.firstWarningHex, stat.firstWarning));
    out.append('}');
    return out.toString();
  }

  static String example(final String hex, final String message) {
    if (hex == null) {
      return "null";
    }
    return "{\"hex\":\"" + hex + "\",\"message\":\"" + escape(message) + "\"}";
  }

  static String escape(final String text) {
    if (text == null) {
      return "";
    }
    StringBuilder out = new StringBuilder(text.length() + 8);
    for (int i = 0; i < text.length(); i++) {
      char c = text.charAt(i);
      switch (c) {
        case '"' -> out.append("\\\"");
        case '\\' -> out.append("\\\\");
        case '\n' -> out.append("\\n");
        case '\r' -> out.append("\\r");
        case '\t' -> out.append("\\t");
        default -> {
          if (c < 0x20) {
            out.append(String.format("\\u%04x", (int) c));
          } else {
            out.append(c);
          }
        }
      }
    }
    return out.toString();
  }
}
