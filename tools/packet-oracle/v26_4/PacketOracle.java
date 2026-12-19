// Plank's packet oracle for the 26.4 server jar, both directions.
//
// It is Plank's own code (the clean-room rule: only the official jar runs, none of its code is
// copied into the repository). `cargo xtask packet-oracle --version 26.4` runs it in a JDK
// container exactly like the 26.3 oracle (`../PacketOracle.java`), which stays as it is.
//
//   java -cp <server jar>:<libraries...> PacketOracle.java --in <frames> --out <report> [--reencode]
//   java -cp <server jar>:<libraries...> PacketOracle.java --serverbound <cases.jsonl>
//   java -cp <server jar>:<libraries...> PacketOracle.java --crypto <crypto.json>
//
// Clientbound (`--in`): the frames of the packet tap, as in the 26.3 oracle, with three more
// checks:
//
// * A file that carries the configuration state is decoded with the registries a client builds
//   from that file's own `registry_data` and `update_tags` packets (the jar's network registry
//   loader), so an entry the client cannot parse or an order that differs is reported.
// * `<file>.names` lines (`<record index> TAB <text>`) name what Plank meant with a record; the
//   decoded packet, printed with registry names instead of ids, must contain the text.
// * `<report dir>/values.txt` keeps the printed form of the first frames of each packet.
//
// Serverbound (`--serverbound`): builds instances of every serverbound packet by reflection
// (every enum constant, optionals present and absent, lists empty and filled) and encodes them
// with the official codecs. Plank's decoder reads the result in `packet-serverbound` (an example
// of `plank-testkit`).

import com.mojang.brigadier.CommandDispatcher;
import com.mojang.brigadier.tree.ArgumentCommandNode;
import com.mojang.brigadier.tree.CommandNode;
import io.netty.buffer.ByteBuf;
import io.netty.buffer.Unpooled;
import it.unimi.dsi.fastutil.ints.Int2ObjectMap;
import it.unimi.dsi.fastutil.ints.Int2ObjectOpenHashMap;
import java.io.BufferedInputStream;
import java.io.DataInputStream;
import java.io.PrintWriter;
import java.lang.reflect.Array;
import java.lang.reflect.Constructor;
import java.lang.reflect.Field;
import java.lang.reflect.Modifier;
import java.lang.reflect.ParameterizedType;
import java.lang.reflect.RecordComponent;
import java.lang.reflect.Type;
import java.lang.reflect.WildcardType;
import java.math.BigInteger;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.KeyFactory;
import java.security.KeyPair;
import java.security.KeyPairGenerator;
import java.security.PrivateKey;
import java.security.PublicKey;
import java.security.SecureRandom;
import java.security.spec.PKCS8EncodedKeySpec;
import java.security.spec.X509EncodedKeySpec;
import java.time.Instant;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.BitSet;
import java.util.Collection;
import java.util.HashMap;
import java.util.HexFormat;
import java.util.IdentityHashMap;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Optional;
import java.util.OptionalInt;
import java.util.Set;
import java.util.TreeMap;
import java.util.TreeSet;
import java.util.UUID;
import java.util.stream.Stream;
import net.minecraft.SharedConstants;
import net.minecraft.commands.CommandBox; // 26.4 only
import net.minecraft.commands.CommandBuildContext;
import net.minecraft.commands.Commands;
import net.minecraft.commands.arguments.SerializableArgument; // 26.4 only
import net.minecraft.commands.arguments.SerializableArgumentTypes; // 26.4 only
import net.minecraft.commands.suggestions.CustomSuggestion; // 26.4 only
import net.minecraft.commands.suggestions.SerializableSuggestionTypes; // 26.4 only
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.Holder;
import net.minecraft.core.HolderLookup;
import net.minecraft.core.HolderSet;
import net.minecraft.core.LayeredRegistryAccess;
import net.minecraft.core.PositionAndRotation;
import net.minecraft.core.Registry;
import net.minecraft.core.RegistryAccess;
import net.minecraft.core.Vec3i;
import net.minecraft.core.component.DataComponentInitializers;
import net.minecraft.core.component.DataComponentPatch;
import net.minecraft.core.component.DataComponentType;
import net.minecraft.core.component.DataComponents;
import net.minecraft.core.component.TypedDataComponent;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.core.registries.Registries;
import net.minecraft.data.registries.VanillaRegistries;
import net.minecraft.nbt.CompoundTag;
import net.minecraft.nbt.StringTag;
import net.minecraft.nbt.Tag;
import net.minecraft.network.FriendlyByteBuf;
import net.minecraft.network.HashedPatchMap;
import net.minecraft.network.HashedStack;
import net.minecraft.network.ProtocolInfo;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.network.chat.Component;
import net.minecraft.network.chat.MessageSignature;
import net.minecraft.network.codec.StreamCodec;
import net.minecraft.network.protocol.Packet;
import net.minecraft.network.protocol.common.ClientboundUpdateTagsPacket;
import net.minecraft.network.protocol.common.custom.BrandPayload;
import net.minecraft.network.protocol.common.custom.CustomPacketPayload;
import net.minecraft.network.protocol.common.custom.DiscardedPayload;
import net.minecraft.network.protocol.common.custom.ModListPayload; // 26.4 only
import net.minecraft.network.protocol.common.custom.PropertyMap; // 26.4 only
import net.minecraft.network.protocol.configuration.ClientboundRegistryDataPacket;
import net.minecraft.network.protocol.configuration.ConfigurationProtocols;
import net.minecraft.network.protocol.game.ClientboundAddEntityPacket;
import net.minecraft.network.protocol.game.ClientboundChunksBiomesPacket;
import net.minecraft.network.protocol.game.ClientboundLevelChunkWithLightPacket;
import net.minecraft.network.protocol.game.ClientboundLoginPacket;
import net.minecraft.network.protocol.game.ClientboundRespawnPacket;
import net.minecraft.network.protocol.game.ClientboundSetEntityDataPacket;
import net.minecraft.network.protocol.game.GameProtocols;
import net.minecraft.network.protocol.handshake.HandshakeProtocols;
import net.minecraft.network.protocol.login.LoginProtocols;
import net.minecraft.network.protocol.login.custom.CustomQueryAnswerPayload;
import net.minecraft.network.protocol.status.StatusProtocols;
import net.minecraft.network.syncher.EntityDataAccessor;
import net.minecraft.network.syncher.EntityDataSerializer;
import net.minecraft.network.syncher.EntityDataSerializers;
import net.minecraft.resources.Identifier;
import net.minecraft.resources.RegistryDataLoader;
import net.minecraft.resources.ResourceKey;
import net.minecraft.server.Bootstrap;
import net.minecraft.server.RegistryLayer;
import net.minecraft.server.packs.PackResources;
import net.minecraft.server.packs.PackType;
import net.minecraft.server.packs.repository.ServerPacksSource;
import net.minecraft.server.packs.resources.MultiPackResourceManager;
import net.minecraft.tags.TagLoader;
import net.minecraft.tags.TagNetworkSerialization;
import net.minecraft.server.permissions.PermissionSet;
import net.minecraft.server.permissions.PermissionSetSupplier;
import net.minecraft.util.crypto.PublicPeerInfo; // 26.4 only
import net.minecraft.util.crypto.SessionCommonInfo; // 26.4 only
import net.minecraft.util.crypto.SessionKeyExchange; // 26.4 only
import net.minecraft.util.crypto.SessionKeys; // 26.4 only
import net.minecraft.util.crypto.StreamCryptoUtils; // 26.4 only
import net.minecraft.util.debug.DebugSubscription;
import net.minecraft.world.effect.MobEffect;
import net.minecraft.world.entity.EntityType;
import net.minecraft.world.entity.EntityTypes;
import net.minecraft.world.entity.player.Abilities;
import net.minecraft.world.flag.FeatureFlags;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.level.LevelHeightAccessor;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.chunk.LevelChunkSection;
import net.minecraft.world.level.chunk.PalettedContainerFactory;
import net.minecraft.world.level.dimension.DimensionType;
import net.minecraft.world.level.gamerules.GameRules;
import net.minecraft.world.phys.BlockHitResult;
import net.minecraft.world.phys.Vec3;

public final class PacketOracle {
  static final HexFormat HEX = HexFormat.of();
  static final int MAGIC = 0x504B5446; // "PKTF"
  static final int VERSION = 1;
  static final String[] STATES = {"login", "configuration", "play", "status"};
  /** Printed frames kept per packet in `values.txt`. */
  static final int VALUES_PER_PACKET = 6;

  static LayeredRegistryAccess<RegistryLayer> layers;
  static List<HolderLookup.RegistryLookup<?>> context;
  static MultiPackResourceManager resources;
  /** Names of registered objects, by identity. */
  static final Map<Object, String> NAMES = new IdentityHashMap<>();

  public static void main(final String[] args) throws Exception {
    Path in = null;
    Path out = null;
    Path serverbound = null;
    Path crypto = null;
    boolean reencode = false;
    for (int i = 0; i < args.length; i++) {
      switch (args[i]) {
        case "--in" -> in = Path.of(args[++i]);
        case "--out" -> out = Path.of(args[++i]);
        case "--serverbound" -> serverbound = Path.of(args[++i]);
        case "--crypto" -> crypto = Path.of(args[++i]);
        case "--reencode" -> reencode = true;
        default -> throw new IllegalArgumentException("unknown argument " + args[i]);
      }
    }
    // begin 26.4 only
    if (crypto != null) {
      crypto(crypto);
    }
    // end 26.4 only
    if (serverbound == null && in == null) {
      return;
    }
    SharedConstants.tryDetectVersion();
    Bootstrap.bootStrap();
    BuiltInRegistries.DATA_COMPONENT_INITIALIZERS
        .build(VanillaRegistries.createWorldLookup())
        .forEach(DataComponentInitializers.PendingComponents::apply);
    RegistryAccess registries = loadRegistries();
    if (serverbound != null) {
      rememberNames(registries);
      new Serverbound(registries).write(serverbound);
      // begin 26.4 only
      commandTree(serverbound.resolveSibling("commands-vanilla.tsv"), registries);
      // end 26.4 only
      defaultComponents(serverbound.resolveSibling("components-vanilla.tsv"), registries);
    }
    if (in != null) {
      clientbound(in, out, registries, reencode);
    }
  }

  // ---------------------------------------------------------------------------------------------
  // Registries
  // ---------------------------------------------------------------------------------------------

  /** The registries of a client that took everything from the core known pack. */
  static RegistryAccess loadRegistries() {
    resources =
        new MultiPackResourceManager(
            PackType.SERVER_DATA,
            List.<PackResources>of(ServerPacksSource.createVanillaPackSource().fullResources()));
    layers = RegistryLayer.createRegistryAccess();
    List<Registry.PendingTags<?>> staticTags =
        TagLoader.loadTagsForExistingRegistries(resources, layers.getLayer(RegistryLayer.STATIC));
    context = TagLoader.buildUpdatedLookups(layers.getAccessForLoading(RegistryLayer.WORLD), staticTags);
    RegistryAccess.Frozen loaded =
        RegistryDataLoader.load(resources, context, RegistryDataLoader.SYNCHRONIZED_REGISTRIES, Runnable::run)
            .join();
    staticTags.forEach(Registry.PendingTags::apply);
    return withStatic(loaded);
  }

  static RegistryAccess withStatic(final RegistryAccess loaded) {
    return new RegistryAccess.ImmutableRegistryAccess(
            Stream.concat(layers.getLayer(RegistryLayer.STATIC).registries(), loaded.registries()))
        .freeze();
  }

  /** The registries a client builds from the configuration packets of one connection. */
  static RegistryAccess fromNetwork(
      final List<ClientboundRegistryDataPacket> data, final ClientboundUpdateTagsPacket tags) {
    Map<ResourceKey<? extends Registry<?>>, RegistryDataLoader.NetworkedRegistryData> entries = new HashMap<>();
    Map<ResourceKey<? extends Registry<?>>, TagNetworkSerialization.NetworkPayload> payloads =
        tags == null ? Map.of() : new HashMap<>(tags.tags());
    for (ClientboundRegistryDataPacket packet : data) {
      TagNetworkSerialization.NetworkPayload payload = payloads.get(packet.registry());
      entries.put(
          packet.registry(),
          new RegistryDataLoader.NetworkedRegistryData(
              packet.entries(), payload == null ? TagNetworkSerialization.NetworkPayload.EMPTY : payload));
    }
    RegistryAccess.Frozen loaded =
        RegistryDataLoader.load(
                entries, resources, context, RegistryDataLoader.SYNCHRONIZED_REGISTRIES, Runnable::run)
            .join();
    return withStatic(loaded);
  }

  /** The songs of the session, in the order of their network ids. */
  static Registry<?> songs;

  static void rememberNames(final RegistryAccess access) {
    NAMES.clear();
    songs = access.lookupOrThrow(Registries.JUKEBOX_SONG);
    access
        .registries()
        .forEach(
            entry -> {
              Registry<?> registry = entry.value();
              for (var element : registry.entrySet()) {
                NAMES.put(element.getValue(), element.getKey().identifier().toString());
              }
            });
  }

  // ---------------------------------------------------------------------------------------------
  // Clientbound
  // ---------------------------------------------------------------------------------------------

  static final class Stat {
    final int state;
    final int id;
    String name = "";
    long count;
    long errors;
    long trailing;
    long warnings;
    long names;
    long reordered;
    String[] firstError;
    String[] firstWarning;

    Stat(final int state, final int id) {
      this.state = state;
      this.id = id;
    }

    void error(final byte[] frame, final String message) {
      this.errors++;
      if (this.firstError == null) {
        this.firstError = new String[] {HEX.formatHex(frame), shorten(message, 600)};
      }
    }

    void warning(final byte[] frame, final String message) {
      this.warnings++;
      if (this.firstWarning == null) {
        this.firstWarning = new String[] {HEX.formatHex(frame), shorten(message, 600)};
      }
    }
  }

  record Frame(int state, byte[] bytes) {}

  static final Map<Integer, Stat> STATS = new TreeMap<>();
  static PrintWriter values;
  static PrintWriter problems;
  /** The chunk sections per section count, reused like a client's. */
  static Map<Integer, LevelChunkSection[]> sectionCache = new HashMap<>();
  /** The section counts of the dimensions in the registry (16 for the nether and the end, 24 for the overworld). */
  static int[] sectionCounts = {16, 24};
  static LevelHeightAccessor levelHeight;
  static PalettedContainerFactory containerFactory;

  static Stat stat(final int state, final int id) {
    return STATS.computeIfAbsent(state * 10_000 + id, key -> new Stat(state, id));
  }

  @SuppressWarnings({"unchecked", "rawtypes"})
  static StreamCodec<ByteBuf, Packet>[] codecs(final RegistryAccess registries) {
    ProtocolInfo<?>[] infos = {
      LoginProtocols.CLIENTBOUND,
      ConfigurationProtocols.CLIENTBOUND,
      GameProtocols.CLIENTBOUND_TEMPLATE.bind(RegistryFriendlyByteBuf.decorator(registries)),
      StatusProtocols.CLIENTBOUND,
    };
    StreamCodec[] codecs = new StreamCodec[infos.length];
    for (int i = 0; i < infos.length; i++) {
      codecs[i] = (StreamCodec) infos[i].codec();
    }
    return codecs;
  }

  static void clientbound(final Path in, final Path out, final RegistryAccess registries, final boolean reencode)
      throws Exception {
    List<Path> files = new ArrayList<>();
    try (var stream = Files.list(in)) {
      stream.filter(p -> p.getFileName().toString().endsWith(".frames")).sorted().forEach(files::add);
    }
    if (files.isEmpty()) {
      System.err.println("no .frames files in " + in);
      System.exit(3);
    }
    values = new PrintWriter(Files.newBufferedWriter(out.resolveSibling("values.txt"), StandardCharsets.UTF_8));
    problems = new PrintWriter(Files.newBufferedWriter(out.resolveSibling("problems.txt"), StandardCharsets.UTF_8));
    long records = 0;
    rememberNested();
    sectionSelfTest(registries);
    for (Path file : files) {
      records += decodeFile(file, registries, reencode);
    }
    values.close();
    problems.close();
    try (PrintWriter writer =
        new PrintWriter(Files.newBufferedWriter(out.resolveSibling("nested.tsv"), StandardCharsets.UTF_8))) {
      NESTED_SEEN.forEach((name, count) -> writer.println(name + "\t" + count));
    }
    try (PrintWriter writer =
        new PrintWriter(Files.newBufferedWriter(out.resolveSibling("stacks.tsv"), StandardCharsets.UTF_8))) {
      SESSION_STACKS.forEach((stack, count) -> writer.println(stack + "\t" + count));
    }
    long errors = 0;
    long warnings = 0;
    try (PrintWriter writer = new PrintWriter(Files.newBufferedWriter(out, StandardCharsets.UTF_8))) {
      for (Stat stat : STATS.values()) {
        writer.println(json(stat));
        errors += stat.errors;
        warnings += stat.warnings;
      }
    }
    System.err.printf(
        "oracle: %d frames in %d files, %d packet ids, %d decode errors, %d re-encode warnings%n",
        records, files.size(), STATS.size(), errors, warnings);
  }

  static List<Frame> readFrames(final Path file) throws Exception {
    List<Frame> frames = new ArrayList<>();
    try (DataInputStream data = new DataInputStream(new BufferedInputStream(Files.newInputStream(file)))) {
      if (data.readInt() != MAGIC || data.readUnsignedByte() != VERSION) {
        throw new IllegalStateException(file + ": not a packet tap file of version " + VERSION);
      }
      while (true) {
        int state = data.read();
        if (state < 0) {
          return frames;
        }
        int length = data.readInt();
        byte[] frame = data.readNBytes(length);
        if (frame.length != length) {
          // The recording process was stopped while it wrote.
          return frames;
        }
        frames.add(new Frame(state, frame));
      }
    }
  }

  static long decodeFile(final Path file, final RegistryAccess known, final boolean reencode) throws Exception {
    List<Frame> frames = readFrames(file);
    Map<Integer, List<String>> expected = new HashMap<>();
    Path names = file.resolveSibling(file.getFileName() + ".names");
    if (Files.exists(names)) {
      for (String line : Files.readAllLines(names)) {
        int tab = line.indexOf('\t');
        expected.computeIfAbsent(Integer.parseInt(line.substring(0, tab)), k -> new ArrayList<>())
            .add(line.substring(tab + 1));
      }
    }

    // The registries this file's own configuration packets give a client. Several connections may
    // share a file; they all get the same plan, so the last complete one is used.
    RegistryAccess registries = known;
    List<ClientboundRegistryDataPacket> data = new ArrayList<>();
    ClientboundUpdateTagsPacket tags = null;
    var configuration = codecs(known)[1];
    for (Frame frame : frames) {
      if (frame.state != 1) {
        continue;
      }
      try {
        Packet<?> packet = configuration.decode(Unpooled.wrappedBuffer(frame.bytes));
        if (packet instanceof ClientboundRegistryDataPacket registry) {
          if (data.stream().anyMatch(seen -> seen.registry().equals(registry.registry()))) {
            checkRegistries(file, data, tags);
            data.clear();
          }
          data.add(registry);
        } else if (packet instanceof ClientboundUpdateTagsPacket update) {
          tags = update;
        }
      } catch (Throwable ignored) {
        // Counted below.
      }
    }
    if (!data.isEmpty()) {
      RegistryAccess built = checkRegistries(file, data, tags);
      if (built != null) {
        registries = built;
      }
    }
    rememberNames(registries);
    containerFactory = PalettedContainerFactory.create(registries);
    levelHeight = defaultHeight(registries);
    sectionCounts = dimensionSectionCounts(registries);
    sectionCache = new HashMap<>();

    ENTITIES.clear();
    var codecs = codecs(registries);
    int index = 0;
    for (Frame frame : frames) {
      decode(file, index, codecs[frame.state], frame, expected.getOrDefault(index, List.of()), reencode);
      index++;
    }
    return frames.size();
  }

  static RegistryAccess checkRegistries(
      final Path file, final List<ClientboundRegistryDataPacket> data, final ClientboundUpdateTagsPacket tags) {
    boolean full = data.stream().flatMap(p -> p.entries().stream()).anyMatch(e -> e.data().isPresent());
    String label = file.getFileName() + " (" + (full ? "entry data sent" : "core pack known") + ")";
    try {
      RegistryAccess built = fromNetwork(data, tags);
      Set<String> sent = new LinkedHashSet<>();
      data.forEach(p -> sent.add(p.registry().identifier().toString()));
      List<String> order = new ArrayList<>();
      RegistryDataLoader.SYNCHRONIZED_REGISTRIES.forEach(r -> order.add(r.key().identifier().toString()));
      System.err.println(
          "oracle: a client accepts the registries of " + label + ": " + sent.size() + " registries, "
              + (new ArrayList<>(sent).equals(order) ? "same list and order as the server" : "SENT " + sent + " SERVER " + order));
      compareOrder(label, data);
      return built;
    } catch (Throwable error) {
      problem("registries of " + label + " rejected: " + describeError(error));
      return null;
    }
  }

  /** Entry order and content of each registry against the server's own pack. */
  static void compareOrder(final String label, final List<ClientboundRegistryDataPacket> data) {
    RegistryAccess own = loadRegistries();
    for (ClientboundRegistryDataPacket packet : data) {
      List<String> sent = new ArrayList<>();
      packet.entries().forEach(e -> sent.add(e.id().toString()));
      List<String> vanilla = new ArrayList<>();
      Registry<?> registry =
          own.registries()
              .filter(entry -> entry.key().equals(packet.registry()))
              .findFirst()
              .map(entry -> (Registry<?>) entry.value())
              .orElse(null);
      if (registry == null) {
        problem(label + ": " + packet.registry().identifier() + " is not a registry of the server");
        continue;
      }
      registry.asHolderIdMap().forEach(h -> vanilla.add(((Holder<?>) h).unwrapKey().orElseThrow().identifier().toString()));
      if (!sent.equals(vanilla)) {
        problem(label + ": " + packet.registry().identifier() + " order: plank " + sent + " vanilla " + vanilla);
      }
    }
  }

  static void problem(final String text) {
    System.err.println("PROBLEM " + shorten(text, 1500));
    if (problems != null) {
      problems.println(text);
    }
  }

  static void decode(
      final Path file,
      final int index,
      final StreamCodec<ByteBuf, Packet> codec,
      final Frame frame,
      final List<String> expected,
      final boolean reencode) {
    int id = readVarInt(frame.bytes);
    Stat stat = stat(frame.state, id);
    stat.count++;
    ByteBuf buf = Unpooled.wrappedBuffer(frame.bytes);
    Packet<?> packet;
    try {
      packet = codec.decode(buf);
    } catch (Throwable error) {
      String text = describeError(error);
      stat.error(frame.bytes, text);
      problems.println(where(file, index, frame, id) + " ERROR " + text + " MEANT " + expected);
      return;
    }
    stat.name = packet.type().toString();
    if (packet instanceof ClientboundLoginPacket login) {
      levelHeight = height(login.commonPlayerSpawnInfo().dimensionType());
    } else if (packet instanceof ClientboundRespawnPacket respawn) {
      levelHeight = height(respawn.commonPlayerSpawnInfo().dimensionType());
    }
    if (stat.count <= 5000 && !stat.name.contains("level_chunk") && !stat.name.contains("light_update")) {
      nested(packet, 0, new IdentityHashMap<>());
    }
    String entityProblem = entityData(packet);
    if (entityProblem != null) {
      stat.error(frame.bytes, entityProblem);
      problems.println(where(file, index, frame, id) + " ENTITY-DATA " + entityProblem);
    }
    String sectionProblem = sections(packet);
    if (sectionProblem != null) {
      stat.error(frame.bytes, sectionProblem);
      problems.println(where(file, index, frame, id) + " SECTION " + sectionProblem);
    }
    String printed = null;
    if (buf.isReadable()) {
      stat.trailing++;
      stat.error(frame.bytes, buf.readableBytes() + " bytes left over after decoding");
      problems.println(where(file, index, frame, id) + " LEFTOVER " + buf.readableBytes() + " " + print(packet));
      return;
    }
    if (file.getFileName().toString().startsWith("tap-")) {
      sessionStacks(packet);
    }
    if (stat.count <= VALUES_PER_PACKET || !expected.isEmpty()) {
      printed = print(packet) + levelEventData(packet);
    }
    if (stat.count <= VALUES_PER_PACKET) {
      values.println(where(file, index, frame, id) + " " + shorten(printed, 3000));
    }
    for (String name : expected) {
      stat.names++;
      if (!printed.contains(name)) {
        stat.error(frame.bytes, "meant " + name + ", a client reads " + shorten(printed, 300));
        problems.println(where(file, index, frame, id) + " NAME meant " + name + ", read " + shorten(printed, 1000));
      }
    }
    if (!reencode || discarded(packet)) {
      return;
    }
    try {
      ByteBuf encodedBuf = Unpooled.buffer();
      ((StreamCodec) codec).encode(encodedBuf, packet);
      byte[] encoded = bytes(encodedBuf);
      if (reordered(encoded, frame.bytes)) {
        // Compound keys and map entries have no fixed order in the game's own encoder.
        stat.reordered++;
      } else if (!Arrays.equals(encoded, frame.bytes)) {
        String difference = difference(frame.bytes, encoded);
        stat.warning(frame.bytes, "re-encode differs: " + difference);
        problems.println(where(file, index, frame, id) + " REENCODE " + difference);
      }
    } catch (Throwable error) {
      stat.warning(frame.bytes, "re-encode failed: " + describeError(error));
      problems.println(where(file, index, frame, id) + " REENCODE-FAILED " + describeError(error));
    }
  }

  /** The height of a dimension a login or respawn packet named: a chunk carries one section per 16 blocks. */
  static LevelHeightAccessor height(final Holder<DimensionType> type) {
    DimensionType dimension = type.value();
    return LevelHeightAccessor.create(dimension.minY(), dimension.height());
  }

  /** The height before a login: the overworld's, so corpus frames (which carry no login) still decode. */
  static LevelHeightAccessor defaultHeight(final RegistryAccess registries) {
    DimensionType overworld =
        registries
            .lookupOrThrow(Registries.DIMENSION_TYPE)
            .getValue(Identifier.withDefaultNamespace("overworld"));
    return overworld == null
        ? LevelHeightAccessor.create(0, 256)
        : LevelHeightAccessor.create(overworld.minY(), overworld.height());
  }

  /** The section counts of the dimensions in the registry. */
  static int[] dimensionSectionCounts(final RegistryAccess registries) {
    TreeSet<Integer> counts = new TreeSet<>();
    for (DimensionType type : registries.lookupOrThrow(Registries.DIMENSION_TYPE)) {
      counts.add(LevelHeightAccessor.create(type.minY(), type.height()).getSectionsCount());
    }
    return counts.stream().mapToInt(Integer::intValue).toArray();
  }

  /** The sections for a section count, made once and reused like a client's. */
  static LevelChunkSection[] sectionsFor(final int count) {
    return sectionCache.computeIfAbsent(
        count,
        size -> {
          LevelChunkSection[] array = new LevelChunkSection[size];
          for (int i = 0; i < size; i++) {
            array[i] = new LevelChunkSection(containerFactory);
          }
          return array;
        });
  }

  /** Reads a chunk packet's section payload with the official class; null when it is whole. */
  static String sections(final Packet<?> packet) {
    if (packet instanceof ClientboundLevelChunkWithLightPacket chunk) {
      return readChunk(chunk.chunkData().getReadBuffer(), false);
    }
    if (packet instanceof ClientboundChunksBiomesPacket biomes) {
      StringBuilder text = new StringBuilder();
      for (ClientboundChunksBiomesPacket.ChunkBiomeData data : biomes.chunkBiomeData()) {
        String problem = readChunk(data.getReadBuffer(), true);
        if (problem != null) {
          text.append(text.length() == 0 ? "" : "; ").append(data.pos()).append(": ").append(problem);
        }
      }
      return text.length() == 0 ? null : text.toString();
    }
    return null;
  }

  /**
   * Reads a chunk payload with the section count of the dimension the last login or respawn
   * named. Frames of two connections share one tap file, so another connection may be in
   * another dimension: a payload that is whole under another dimension's count is accepted
   * (the count cannot be told apart in the tap).
   */
  static String readChunk(final FriendlyByteBuf buffer, final boolean biomesOnly) {
    byte[] payload = bytes(buffer);
    int preferred = levelHeight.getSectionsCount();
    String first =
        readSections(
            sectionsFor(preferred), new FriendlyByteBuf(Unpooled.wrappedBuffer(payload)), biomesOnly);
    if (first == null) {
      return null;
    }
    for (int count : sectionCounts) {
      if (count == preferred) {
        continue;
      }
      String other =
          readSections(
              sectionsFor(count), new FriendlyByteBuf(Unpooled.wrappedBuffer(payload)), biomesOnly);
      if (other == null) {
        return null;
      }
    }
    return first;
  }

  /**
   * Reads one section per entry of {@code into} from {@code buffer} with {@code LevelChunkSection}
   * (block states and biomes, or only biomes for a chunks_biomes payload) and resolves every
   * value, so an id the registry does not have throws. Returns the problem, or null when every
   * section read and no byte is left over.
   */
  static String readSections(
      final LevelChunkSection[] into, final FriendlyByteBuf buffer, final boolean biomesOnly) {
    try {
      for (LevelChunkSection section : into) {
        if (biomesOnly) {
          section.readBiomes(buffer);
          section.getBiomes().count((value, count) -> {});
        } else {
          section.read(buffer);
          section.getStates().count((value, count) -> {});
          section.getBiomes().count((value, count) -> {});
        }
      }
    } catch (Throwable error) {
      return (biomesOnly ? "biomes: " : "section: ") + describeError(error);
    }
    if (buffer.isReadable()) {
      return buffer.readableBytes()
          + " bytes left over after "
          + into.length
          + (biomesOnly ? " biome sections" : " sections");
    }
    return null;
  }

  /**
   * Proves that {@link #readSections} catches a wrong section: the official writer's payload
   * reads back, while one extra byte, a truncation, an unknown block state and an unknown biome
   * are rejected (and the same for a biomes-only payload). Runs in every run, so a reader that
   * stopped checking fails it instead of passing.
   */
  static void sectionSelfTest(final RegistryAccess registries) {
    PalettedContainerFactory factory = PalettedContainerFactory.create(registries);
    List<String> failures = new ArrayList<>();
    FriendlyByteBuf written = new FriendlyByteBuf(Unpooled.buffer());
    new LevelChunkSection(factory).write(written);
    byte[] valid = bytes(written);
    LevelChunkSection[] one = {new LevelChunkSection(factory)};
    String problem = readSections(one, new FriendlyByteBuf(Unpooled.wrappedBuffer(valid)), false);
    if (problem != null) {
      failures.add("the official writer's section was rejected: " + problem);
    } else {
      long[] states = {0};
      long[] biomes = {0};
      one[0].getStates().count((value, count) -> states[0] += count);
      one[0].getBiomes().count((value, count) -> biomes[0] += count);
      System.err.printf(
          "control: one section reads %d block states and %d biome cells%n", states[0], biomes[0]);
      if (states[0] != 4096) {
        failures.add("a section has " + states[0] + " block states, not 4096");
      }
    }
    rejects(failures, factory, "one extra byte", Arrays.copyOf(valid, valid.length + 1), false);
    rejects(failures, factory, "a truncated section", Arrays.copyOf(valid, valid.length - 1), false);
    rejects(failures, factory, "an unknown block state", unknownBlockState(), false);
    rejects(failures, factory, "an unknown biome", unknownBiome(registries), false);
    FriendlyByteBuf biomeBytes = new FriendlyByteBuf(Unpooled.buffer());
    new LevelChunkSection(factory).getBiomes().write(biomeBytes);
    byte[] biomes = bytes(biomeBytes);
    accepts(failures, factory, "the official biome writer's payload", biomes, true);
    rejects(failures, factory, "one extra biome byte", Arrays.copyOf(biomes, biomes.length + 1), true);
    if (!failures.isEmpty()) {
      throw new IllegalStateException("section self-test failed: " + failures);
    }
    System.err.println(
        "control: the section reader accepts the official writer and rejects a broken section");
  }

  static void accepts(
      final List<String> failures,
      final PalettedContainerFactory factory,
      final String what,
      final byte[] payload,
      final boolean biomesOnly) {
    String problem = readSection(factory, payload, biomesOnly);
    if (problem != null) {
      failures.add(what + " was rejected: " + problem);
    }
  }

  static void rejects(
      final List<String> failures,
      final PalettedContainerFactory factory,
      final String what,
      final byte[] payload,
      final boolean biomesOnly) {
    String problem = readSection(factory, payload, biomesOnly);
    if (problem == null) {
      failures.add(what + " was accepted");
    }
  }

  static String readSection(
      final PalettedContainerFactory factory, final byte[] payload, final boolean biomesOnly) {
    LevelChunkSection[] one = {new LevelChunkSection(factory)};
    return readSections(one, new FriendlyByteBuf(Unpooled.wrappedBuffer(payload)), biomesOnly);
  }

  /** A section whose block palette names a state the block state registry does not have. */
  static byte[] unknownBlockState() {
    FriendlyByteBuf buffer = new FriendlyByteBuf(Unpooled.buffer());
    buffer.writeShort(0);
    buffer.writeShort(0);
    buffer.writeByte(4); // bits: the linear palette
    buffer.writeVarInt(1);
    buffer.writeVarInt(Block.BLOCK_STATE_REGISTRY.size());
    return bytes(buffer);
  }

  /** A section with a valid block container and a biome palette entry the biome registry does not have. */
  static byte[] unknownBiome(final RegistryAccess registries) {
    FriendlyByteBuf buffer = new FriendlyByteBuf(Unpooled.buffer());
    buffer.writeShort(0);
    buffer.writeShort(0);
    buffer.writeByte(0);
    buffer.writeVarInt(Block.BLOCK_STATE_REGISTRY.getId(Blocks.AIR.defaultBlockState()));
    buffer.writeByte(1); // bits: the linear palette
    buffer.writeVarInt(1);
    buffer.writeVarInt(registries.lookupOrThrow(Registries.BIOME).size());
    return bytes(buffer);
  }

  /** Entity types by network id, from the packets of the file read so far. */
  static final Map<Integer, EntityType<?>> ENTITIES = new HashMap<>();

  /** The synched fields of each entity type by index: `<class>.<field>` and the serializer. */
  static final Map<EntityType<?>, Map<Integer, Map.Entry<String, EntityDataSerializer<?>>>> FIELDS =
      new IdentityHashMap<>();

  /**
   * The client assigns entity data by index to the fields of its own entity class and drops the
   * connection when the serializer is another one, so each item is checked against the fields the
   * class of the announced entity declares. The names land in `values.txt`.
   */
  static String entityData(final Packet<?> packet) {
    if (packet instanceof ClientboundAddEntityPacket add) {
      ENTITIES.put(add.getId(), add.getType());
      return null;
    }
    if (packet instanceof ClientboundLoginPacket login) {
      ENTITIES.put(login.playerId(), EntityTypes.PLAYER);
      return null;
    }
    if (!(packet instanceof ClientboundSetEntityDataPacket data)) {
      return null;
    }
    EntityType<?> type = ENTITIES.get(data.id());
    if (type == null) {
      return null;
    }
    var fields = FIELDS.computeIfAbsent(type, PacketOracle::fields);
    StringBuilder wrong = new StringBuilder();
    StringBuilder named = new StringBuilder();
    for (var item : data.packedItems()) {
      var field = fields.get(item.id());
      named.append(field == null ? "?" + item.id() : field.getKey()).append('=').append(print(item.value())).append("; ");
      if (field == null) {
        wrong.append("index ").append(item.id()).append(" does not exist; ");
      } else if (field.getValue() != item.serializer()) {
        wrong.append(item.id()).append(' ').append(field.getKey()).append(" has serializer ")
            .append(EntityDataSerializers.getSerializedId(field.getValue())).append(", sent ")
            .append(EntityDataSerializers.getSerializedId(item.serializer())).append("; ");
      }
    }
    String name = EntityType.getKey(type).toString();
    if (ENTITY_VALUES.add(name + " " + named)) {
      values.println("entity-data " + name + " " + shorten(named.toString(), 1500));
    }
    return wrong.isEmpty() ? null : name + ": " + wrong;
  }

  static final Set<String> ENTITY_VALUES = new LinkedHashSet<>();

  static Map<Integer, Map.Entry<String, EntityDataSerializer<?>>> fields(final EntityType<?> type) {
    Map<Integer, Map.Entry<String, EntityDataSerializer<?>>> fields = new TreeMap<>();
    try {
      Class<?> entity = null;
      for (Field field : EntityTypes.class.getDeclaredFields()) {
        if (Modifier.isStatic(field.getModifiers()) && field.getGenericType() instanceof ParameterizedType generic
            && field.getType() == EntityType.class) {
          field.setAccessible(true);
          if (field.get(null) == type) {
            entity = raw(generic.getActualTypeArguments()[0]);
          }
        }
      }
      for (Class<?> at = entity; at != null && at != Object.class; at = at.getSuperclass()) {
        for (Field field : at.getDeclaredFields()) {
          if (Modifier.isStatic(field.getModifiers()) && field.getType() == EntityDataAccessor.class) {
            field.setAccessible(true);
            EntityDataAccessor<?> accessor = (EntityDataAccessor<?>) field.get(null);
            fields.put(accessor.id(), Map.entry(at.getSimpleName() + "." + field.getName(), accessor.serializer()));
          }
        }
      }
    } catch (ReflectiveOperationException error) {
      throw new IllegalStateException(error);
    }
    return fields;
  }

  static String where(final Path file, final int index, final Frame frame, final int id) {
    Stat stat = stat(frame.state, id);
    return file.getFileName() + "#" + index + " " + STATES[frame.state] + " " + id + " " + stat.name;
  }

  // ---------------------------------------------------------------------------------------------
  // Printing values with names
  // ---------------------------------------------------------------------------------------------

  // ---------------------------------------------------------------------------------------------
  // Which nested codecs the frames reach
  // ---------------------------------------------------------------------------------------------

  /** The registries whose entries pick a nested codec. */
  static final List<String> NESTED =
      List.of(
          "data_component_type", "particle_type", "slot_display", "recipe_display", "command_argument_type",
          "command_suggestion_type", "number_format_type", "consume_effect_type", "position_source_type",
          "data_component_predicate_type", "stat_type", "dialog_type", "debug_subscription");

  static final Map<Object, String> NESTED_NAMES = new IdentityHashMap<>();
  static final Map<String, Long> NESTED_SEEN = new TreeMap<>();
  static final Map<Class<?>, List<Field>> NESTED_FIELDS = new HashMap<>();

  static void rememberNested() throws Exception {
    for (String name : NESTED) {
      Registry<?> registry =
          BuiltInRegistries.REGISTRY.getValue(Identifier.withDefaultNamespace(name));
      if (registry == null) {
        // Not in this version.
        continue;
      }
      for (var element : registry.entrySet()) {
        NESTED_NAMES.put(element.getValue(), name + "\t" + element.getKey().identifier());
      }
    }
    for (Field field : EntityDataSerializers.class.getDeclaredFields()) {
      field.setAccessible(true);
      if (Modifier.isStatic(field.getModifiers())
          && field.get(null) instanceof EntityDataSerializer<?> serializer
          && EntityDataSerializers.getSerializedId(serializer) >= 0) {
        NESTED_NAMES.put(serializer, "entity_data_serializer\t" + field.getName().toLowerCase(Locale.ROOT));
      }
    }
    NESTED_NAMES.values().forEach(name -> NESTED_SEEN.put(name, 0L));
  }

  static void nested(final Object value, final int depth, final Map<Object, Boolean> seen) {
    if (value == null || depth > 24 || value instanceof CharSequence || value instanceof Number
        || value instanceof Boolean || value instanceof Enum<?> || value instanceof Tag) {
      return;
    }
    String name = NESTED_NAMES.get(value);
    if (name != null) {
      NESTED_SEEN.merge(name, 1L, Long::sum);
      return;
    }
    if (NAMES.containsKey(value) || value instanceof Registry<?> || seen.put(value, true) != null) {
      return;
    }
    if (value instanceof Holder<?> holder) {
      if (holder.unwrapKey().isEmpty()) {
        nested(holder.value(), depth + 1, seen);
      } else if (NESTED_NAMES.containsKey(holder.value())) {
        nested(holder.value(), depth + 1, seen);
      }
      return;
    }
    if (value instanceof HolderSet<?> set && set.unwrap().left().isPresent()) {
      // A tag is sent by name; the client has no contents for it while decoding.
      return;
    }
    if (value instanceof Optional<?> optional) {
      nested(optional.orElse(null), depth + 1, seen);
      return;
    }
    if (value instanceof Map<?, ?> map) {
      map.forEach(
          (k, v) -> {
            nested(k, depth + 1, seen);
            nested(v, depth + 1, seen);
          });
      return;
    }
    if (value instanceof Iterable<?> list) {
      list.forEach(element -> nested(element, depth + 1, seen));
      return;
    }
    if (value instanceof Object[] array) {
      for (Object element : array) {
        nested(element, depth + 1, seen);
      }
      return;
    }
    if (!value.getClass().getName().startsWith("net.minecraft.")) {
      return;
    }
    for (String method : new String[] {"type", "getType"}) {
      try {
        var getter = value.getClass().getMethod(method);
        getter.setAccessible(true);
        Object type = getter.invoke(value);
        if (type != null && NESTED_NAMES.containsKey(type)) {
          NESTED_SEEN.merge(NESTED_NAMES.get(type), 1L, Long::sum);
        }
      } catch (ReflectiveOperationException | RuntimeException ignored) {
        // No such method.
      }
    }
    for (Field field : NESTED_FIELDS.computeIfAbsent(value.getClass(), PacketOracle::instanceFields)) {
      try {
        nested(field.get(value), depth + 1, seen);
      } catch (IllegalAccessException error) {
        throw new IllegalStateException(error);
      }
    }
  }

  /** Packet, place in it and component, with the number of stacks a real session sent like that. */
  static final Map<String, Long> SESSION_STACKS = new TreeMap<>();

  /** Counts the components in the patches of the stacks of the packets that carry stacks in play. */
  static void sessionStacks(final Packet<?> packet) {
    if (packet instanceof net.minecraft.network.protocol.game.ClientboundSetEquipmentPacket equipment) {
      equipment.getSlots().forEach(
          slot -> sessionStack(packet, slot.getFirst().getName(), slot.getSecond().getComponentsPatch()));
    } else if (packet instanceof net.minecraft.network.protocol.game.ClientboundSetEntityDataPacket data) {
      for (var item : data.packedItems()) {
        if (item.value() instanceof net.minecraft.world.item.ItemStack stack) {
          sessionStack(packet, "item", stack.getComponentsPatch());
        }
      }
    } else if (packet instanceof net.minecraft.network.protocol.game.ClientboundMerchantOffersPacket merchant) {
      for (var offer : merchant.getOffers()) {
        sessionStack(packet, "cost", offer.getItemCostA().components().asPatch());
        offer.getItemCostB().ifPresent(cost -> sessionStack(packet, "cost", cost.components().asPatch()));
        sessionStack(packet, "result", offer.getResult().getComponentsPatch());
      }
    } else if (packet instanceof net.minecraft.network.protocol.game.ClientboundUpdateAdvancementsPacket update) {
      for (var added : update.added()) {
        String id = added.advancement().id().toString();
        added.advancement().value().display()
            .ifPresent(display -> sessionStack(packet, id, display.icon().components()));
      }
    } else if (packet instanceof net.minecraft.network.protocol.game.ClientboundContainerSetContentPacket content) {
      content.items().forEach(stack -> sessionStack(packet, "slot", stack.getComponentsPatch()));
    }
  }

  static void sessionStack(final Packet<?> packet, final String place, final DataComponentPatch patch) {
    for (var type : patch.split().added().keySet()) {
      String key = packet.type().id() + "\t" + place + "\t" + BuiltInRegistries.DATA_COMPONENT_TYPE.getKey(type);
      SESSION_STACKS.merge(key, 1L, Long::sum);
    }
  }

  static List<Field> instanceFields(final Class<?> type) {
    List<Field> fields = new ArrayList<>();
    for (Class<?> c = type; c != null && c.getName().startsWith("net.minecraft."); c = c.getSuperclass()) {
      for (Field field : c.getDeclaredFields()) {
        if (!Modifier.isStatic(field.getModifiers()) && !field.getType().isPrimitive()) {
          field.setAccessible(true);
          fields.add(field);
        }
      }
    }
    return fields;
  }

  static String print(final Object value) {
    StringBuilder out = new StringBuilder();
    print(value, out, 0, new IdentityHashMap<>());
    return out.toString();
  }

  static void print(final Object value, final StringBuilder out, final int depth, final Map<Object, Boolean> seen) {
    if (value == null) {
      out.append("null");
      return;
    }
    if (out.length() > 200_000) {
      out.append("...");
      return;
    }
    if (value instanceof Number || value instanceof Boolean || value instanceof UUID || value instanceof Tag
        || value instanceof Identifier || value instanceof Instant || value instanceof BitSet
        || value instanceof Component || value instanceof Vec3i || value instanceof Vec3) {
      out.append(value);
      return;
    }
    if (value instanceof CharSequence) {
      out.append('"').append(value).append('"');
      return;
    }
    if (value instanceof Enum<?> constant) {
      out.append(constant.name());
      return;
    }
    if (value instanceof ResourceKey<?> key) {
      out.append(key.identifier());
      return;
    }
    if (value instanceof Optional<?> optional) {
      if (optional.isEmpty()) {
        out.append("none");
      } else {
        out.append("some ");
        print(optional.get(), out, depth + 1, seen);
      }
      return;
    }
    if (value instanceof OptionalInt optional) {
      out.append(optional.isEmpty() ? "none" : "some " + optional.getAsInt());
      return;
    }
    if (value instanceof Holder<?> holder) {
      var key = holder.unwrapKey();
      if (key.isPresent()) {
        out.append(key.get().identifier());
      } else {
        out.append("direct ");
        print(holder.value(), out, depth + 1, seen);
      }
      return;
    }
    if (value instanceof HolderSet<?> set) {
      var tag = set.unwrapKey();
      if (tag.isPresent()) {
        out.append('#').append(tag.get().location());
      } else {
        print(set.stream().toList(), out, depth + 1, seen);
      }
      return;
    }
    String name = NAMES.get(value);
    if (name != null) {
      out.append(name);
      return;
    }
    if (value instanceof EntityDataSerializer<?> serializer) {
      out.append("serializer ").append(EntityDataSerializers.getSerializedId(serializer));
      return;
    }
    if (value instanceof net.minecraft.world.level.block.state.BlockState) {
      out.append(value);
      return;
    }
    if (value.getClass().isArray()) {
      int length = Array.getLength(value);
      if (value instanceof byte[] bytes) {
        out.append("bytes[").append(length).append("] ").append(HEX.formatHex(Arrays.copyOf(bytes, Math.min(length, 64))));
        return;
      }
      out.append('[');
      for (int i = 0; i < length && i < 400; i++) {
        out.append(i == 0 ? "" : ", ");
        print(Array.get(value, i), out, depth + 1, seen);
      }
      out.append(']');
      return;
    }
    if (value instanceof Map<?, ?> map) {
      out.append('{');
      map.forEach(
          (k, v) -> {
            print(k, out, depth + 1, seen);
            out.append('=');
            print(v, out, depth + 1, seen);
            out.append(", ");
          });
      out.append('}');
      return;
    }
    if (value instanceof Collection<?> collection) {
      out.append('[');
      boolean first = true;
      for (Object element : collection) {
        out.append(first ? "" : ", ");
        first = false;
        print(element, out, depth + 1, seen);
      }
      out.append(']');
      return;
    }
    if (depth > 14 || seen.put(value, true) != null) {
      out.append(value.getClass().getSimpleName()).append("(...)");
      return;
    }
    if (value instanceof ItemStack stack) {
      if (stack.isEmpty()) {
        out.append("empty stack");
      } else {
        out.append(stack.getCount()).append(" x ").append(NAMES.get(stack.getItem())).append(' ');
        print(stack.getComponentsPatch(), out, depth + 1, seen);
      }
      seen.remove(value);
      return;
    }
    if (value instanceof DataComponentPatch patch) {
      DataComponentPatch.SplitResult split = patch.split();
      out.append("patch");
      for (var component : split.added()) {
        print(component.type(), out.append(' '), depth + 1, seen);
        print(component.value(), out.append('='), depth + 1, seen);
      }
      for (var component : split.removed()) {
        print(component, out.append(" !"), depth + 1, seen);
      }
      seen.remove(value);
      return;
    }
    if (value instanceof Map.Entry<?, ?> entry) {
      print(entry.getKey(), out, depth + 1, seen);
      out.append('=');
      print(entry.getValue(), out, depth + 1, seen);
      seen.remove(value);
      return;
    }
    Class<?> type = value.getClass();
    if (!type.getName().startsWith("net.minecraft.") && !type.getName().startsWith("com.mojang.authlib")) {
      out.append(value);
      seen.remove(value);
      return;
    }
    out.append(type.getSimpleName()).append('(');
    boolean first = true;
    for (Class<?> at = type; at != null && at != Object.class; at = at.getSuperclass()) {
      for (Field field : at.getDeclaredFields()) {
        if (Modifier.isStatic(field.getModifiers()) || field.isSynthetic()) {
          continue;
        }
        out.append(first ? "" : ", ").append(field.getName()).append('=');
        first = false;
        try {
          field.setAccessible(true);
          print(field.get(value), out, depth + 1, seen);
        } catch (Throwable error) {
          out.append('?');
        }
      }
    }
    out.append(')');
    seen.remove(value);
  }

  // ---------------------------------------------------------------------------------------------
  // Serverbound
  // ---------------------------------------------------------------------------------------------

  /** Builds and encodes instances of every serverbound packet. */
  static final class Serverbound {
    final RegistryAccess registries;
    final KeyPair rsa;
    final PublicKey xdh;
    PrintWriter writer;
    int cases;

    Serverbound(final RegistryAccess registries) throws Exception {
      this.registries = registries;
      // Fixed keys, so that a rerun writes the same bytes.
      SecureRandom random = SecureRandom.getInstance("SHA1PRNG");
      random.setSeed(264);
      KeyPairGenerator generator = KeyPairGenerator.getInstance("RSA");
      generator.initialize(2048, random);
      this.rsa = generator.generateKeyPair();
      this.xdh = xdhPublic(CLIENT_PUBLIC);
    }

    void write(final Path out) throws Exception {
      this.writer = new PrintWriter(Files.newBufferedWriter(out, StandardCharsets.UTF_8));
      GameProtocols.Context context =
          new GameProtocols.Context() {
            @Override
            public boolean hasInfiniteMaterials() {
              return true;
            }

            @Override
            public boolean canUseCommandBlocks() {
              return true;
            }
          };
      state("handshake", HandshakeProtocols.SERVERBOUND, HandshakeProtocols.SERVERBOUND_TEMPLATE);
      state("status", StatusProtocols.SERVERBOUND, StatusProtocols.SERVERBOUND_TEMPLATE);
      state("login", LoginProtocols.SERVERBOUND, LoginProtocols.SERVERBOUND_TEMPLATE);
      state("configuration", ConfigurationProtocols.SERVERBOUND, ConfigurationProtocols.SERVERBOUND_TEMPLATE);
      state(
          "play",
          GameProtocols.SERVERBOUND_TEMPLATE.bind(RegistryFriendlyByteBuf.decorator(this.registries), context),
          GameProtocols.SERVERBOUND_TEMPLATE);
      this.writer.close();
      System.err.println("oracle: " + this.cases + " serverbound cases");
    }

    @SuppressWarnings({"unchecked", "rawtypes"})
    void state(final String state, final ProtocolInfo<?> info, final ProtocolInfo.DetailsProvider details) throws Exception {
      StreamCodec<ByteBuf, Packet> codec = (StreamCodec) info.codec();
      for (Entry entry : entries(details)) {
        Map<String, Packet> instances = new LinkedHashMap<>();
        try {
          instances = instances(entry.type);
        } catch (Throwable error) {
          System.err.println("PROBLEM " + state + " " + entry.name + ": no instance: " + describeError(error));
        }
        int written = 0;
        for (var instance : instances.entrySet()) {
          try {
            ByteBuf buf = Unpooled.buffer();
            codec.encode(buf, instance.getValue());
            byte[] bytes = bytes(buf);
            // What the server's own decoder reads back from those bytes.
            ByteBuf again = Unpooled.wrappedBuffer(bytes);
            String printed = print(codec.decode(again));
            this.writer.println(
                "{\"state\":\"" + state + "\",\"id\":" + readVarInt(bytes) + ",\"packet\":\"" + entry.name
                    + "\",\"case\":\"" + escape(instance.getKey()) + "\",\"hex\":\"" + HEX.formatHex(bytes)
                    + "\",\"leftover\":" + again.readableBytes()
                    + ",\"vanilla\":\"" + escape(printed) + "\"}");
            written++;
            this.cases++;
          } catch (Throwable error) {
            System.err.println(
                "note: " + state + " " + entry.name + " " + instance.getKey() + " is not encodable: "
                    + shorten(describeError(error), 200));
          }
        }
        if (written == 0) {
          System.err.println("PROBLEM " + state + " " + entry.name + ": no case");
        }
      }
    }

    record Entry(String name, Class<?> type) {}

    /** The packets of a protocol, with the class that declares each packet type. */
    List<Entry> entries(final ProtocolInfo.DetailsProvider info) throws Exception {
      Map<String, Class<?>> classes = new HashMap<>();
      for (Class<?> holder :
          List.of(
              net.minecraft.network.protocol.game.GamePacketTypes.class,
              net.minecraft.network.protocol.common.CommonPacketTypes.class,
              net.minecraft.network.protocol.configuration.ConfigurationPacketTypes.class,
              net.minecraft.network.protocol.cookie.CookiePacketTypes.class,
              net.minecraft.network.protocol.login.LoginPacketTypes.class,
              net.minecraft.network.protocol.ping.PingPacketTypes.class,
              net.minecraft.network.protocol.status.StatusPacketTypes.class,
              net.minecraft.network.protocol.handshake.HandshakePacketTypes.class)) {
        for (Field field : holder.getDeclaredFields()) {
          if (!Modifier.isStatic(field.getModifiers())
              || !(field.getGenericType() instanceof ParameterizedType generic)) {
            continue;
          }
          field.setAccessible(true);
          Object type = field.get(null);
          if (type instanceof net.minecraft.network.protocol.PacketType<?> packetType) {
            classes.put(packetType.toString(), raw(generic.getActualTypeArguments()[0]));
          }
        }
      }
      List<Entry> entries = new ArrayList<>();
      info.details()
          .listPackets(
              (type, id) -> entries.add(new Entry(type.id().toString(), classes.get(type.toString()))));
      return entries;
    }

    Map<String, Packet> instances(final Class<?> type) throws Exception {
      Map<String, Packet> out = new LinkedHashMap<>();
      if (type == net.minecraft.network.protocol.game.ServerboundPlayerCommandPacket.class) {
        // Its constructor takes an entity; the decoder builds it from an id instead.
        for (int action = 0; action < net.minecraft.network.protocol.game.ServerboundPlayerCommandPacket.Action.values().length; action++) {
          var buf = new net.minecraft.network.FriendlyByteBuf(Unpooled.buffer());
          buf.writeVarInt(1001);
          buf.writeVarInt(action);
          buf.writeVarInt(action == 3 ? 77 : 0);
          var packet = net.minecraft.network.protocol.game.ServerboundPlayerCommandPacket.STREAM_CODEC.decode(buf);
          out.put("action=" + packet.getAction(), packet);
        }
        return out;
      }
      for (var value : composite(type).entrySet()) {
        out.put(value.getKey(), (Packet) value.getValue());
      }
      return out;
    }

    /**
     * One instance with a base value for every constructor parameter, then one per other value of
     * each parameter.
     */
    Map<String, Object> composite(final Class<?> type) throws Exception {
      Map<String, Object> out = new LinkedHashMap<>();
      for (Field field : type.getDeclaredFields()) {
        if (Modifier.isStatic(field.getModifiers()) && field.getName().equals("INSTANCE")) {
          field.setAccessible(true);
          out.put("unit", field.get(null));
          return out;
        }
      }
      Constructor<?> constructor = constructor(type);
      constructor.setAccessible(true);
      Type[] types = constructor.getGenericParameterTypes();
      String[] names = new String[types.length];
      RecordComponent[] components = type.isRecord() ? type.getRecordComponents() : null;
      List<List<Map.Entry<String, Object>>> options = new ArrayList<>();
      for (int i = 0; i < types.length; i++) {
        names[i] = components != null && components.length == types.length ? components[i].getName() : "arg" + i;
        Map<String, Object> choices = choices(types[i], i, names[i]);
        options.add(new ArrayList<>(choices.entrySet()));
      }
      Object[] base = new Object[types.length];
      for (int i = 0; i < types.length; i++) {
        base[i] = options.get(i).getFirst().getValue();
      }
      out.put("base", construct(constructor, base));
      for (int i = 0; i < types.length; i++) {
        for (var option : options.get(i).subList(1, options.get(i).size())) {
          Object[] arguments = base.clone();
          arguments[i] = option.getValue();
          try {
            out.put(names[i] + "=" + option.getKey(), construct(constructor, arguments));
          } catch (Throwable error) {
            System.err.println("note: " + type.getSimpleName() + " refuses " + names[i] + "=" + option.getKey());
          }
        }
      }
      return out;
    }

    static Object construct(final Constructor<?> constructor, final Object[] arguments) throws Exception {
      return constructor.newInstance(arguments);
    }

    static Constructor<?> constructor(final Class<?> type) throws Exception {
      if (type.isRecord()) {
        return type.getDeclaredConstructor(
            Arrays.stream(type.getRecordComponents()).map(RecordComponent::getType).toArray(Class<?>[]::new));
      }
      Constructor<?> best = null;
      for (Constructor<?> candidate : type.getDeclaredConstructors()) {
        boolean buffer = Arrays.stream(candidate.getParameterTypes()).anyMatch(ByteBuf.class::isAssignableFrom);
        if (!buffer && (best == null || candidate.getParameterCount() > best.getParameterCount())) {
          best = candidate;
        }
      }
      if (best == null) {
        throw new IllegalStateException("no constructor of " + type);
      }
      return best;
    }

    static Map<String, Object> list(final Object... values) {
      Map<String, Object> out = new LinkedHashMap<>();
      for (Object value : values) {
        out.put(shorten(print(value), 60), value);
      }
      return out;
    }

    /** The values tried for one parameter: the first is the base value. */
    Map<String, Object> choices(final Type type, final int index, final String name) throws Exception {
      Class<?> raw = raw(type);
      if (raw == boolean.class || raw == Boolean.class) {
        return list(false, true);
      }
      if (raw == int.class || raw == Integer.class) {
        return list(index + 3, 0, 1001 + index, -5);
      }
      if (raw == long.class || raw == Long.class) {
        return list(0x0102030405060708L + index, -1L);
      }
      if (raw == short.class || raw == Short.class) {
        return list((short) (40 + index), (short) -999);
      }
      if (raw == byte.class || raw == Byte.class) {
        return list((byte) (20 + index), (byte) -1);
      }
      if (raw == float.class || raw == Float.class) {
        return list(0.25F + index, -90.5F);
      }
      if (raw == double.class || raw == Double.class) {
        return list(10.5 + index, -20.25);
      }
      if (raw == String.class) {
        return list("text" + index, "");
      }
      if (raw == UUID.class) {
        return list(UUID.fromString("00112233-4455-6677-8899-aabbccddeeff"));
      }
      if (raw == Identifier.class) {
        return list(Identifier.parse("plank:id" + index));
      }
      if (raw == Instant.class) {
        return list(Instant.ofEpochMilli(1_765_900_000_123L));
      }
      if (raw == BlockPos.class) {
        return list(new BlockPos(11, -22, 33), new BlockPos(-30_000_000, 319, 29_999_999));
      }
      if (raw == Vec3i.class) {
        return list(new Vec3i(4, 5, 6));
      }
      if (raw == Vec3.class) {
        return list(new Vec3(0.25, 0.5, 0.75), Vec3.ZERO, new Vec3(-1.5, 2.0, 100.0));
      }
      if (raw == PositionAndRotation.class) {
        Map<String, Object> out = new LinkedHashMap<>();
        out.put("first", PositionAndRotation.of(new Vec3(10.5, -20.25, 30.125), 45.5F, -12.25F));
        out.put("second", PositionAndRotation.of(new Vec3(-1.0, 0.0, 2.0), -179.5F, 90.0F));
        return out;
      }
      if (raw == Component.class) {
        return list(Component.literal("message"));
      }
      if (raw == BlockHitResult.class) {
        Map<String, Object> out = new LinkedHashMap<>();
        for (Direction direction : Direction.values()) {
          out.put(direction.name(), new BlockHitResult(new Vec3(11.25, -21.5, 33.75), direction, new BlockPos(11, -22, 33), false));
        }
        out.put("inside", new BlockHitResult(new Vec3(11.25, -21.5, 33.75), Direction.UP, new BlockPos(11, -22, 33), true));
        out.put("border", new BlockHitResult(new Vec3(11.25, -21.5, 33.75), Direction.UP, new BlockPos(11, -22, 33), false, true));
        return out;
      }
      if (raw == BitSet.class) {
        return list(BitSet.valueOf(new long[] {0b1010_0000_0000_0000_0101L}), new BitSet());
      }
      if (raw == byte[].class) {
        byte[] bytes = new byte[name.equals("bytes") ? 256 : 32];
        for (int i = 0; i < bytes.length; i++) {
          bytes[i] = (byte) (i * 7 + 1);
        }
        Map<String, Object> out = list(bytes);
        if (name.equals("payload")) {
          out.put("null", null);
        }
        return out;
      }
      if (raw == PublicKey.class) {
        return name.equals("clientKey") ? list(this.xdh) : list(this.rsa.getPublic());
      }
      if (raw == Tag.class) {
        CompoundTag tag = new CompoundTag();
        tag.putString("key", "value");
        tag.putInt("number", 7);
        return list(tag, StringTag.valueOf("plain"));
      }
      if (raw == ItemStack.class) {
        ItemStack named = new ItemStack(Items.DIAMOND_SWORD, 1);
        named.set(DataComponents.CUSTOM_NAME, Component.literal("Name"));
        named.set(DataComponents.DAMAGE, 12);
        named.remove(DataComponents.RARITY);
        Map<String, Object> out = list(new ItemStack(Items.STONE, 3), ItemStack.EMPTY);
        out.put("components", named);
        return out;
      }
      if (raw == HashedStack.class) {
        Map<String, Object> out = new LinkedHashMap<>();
        out.put("plain", hashed(Map.of(), Set.of()));
        out.put("empty", HashedStack.EMPTY);
        out.put("components", hashed(Map.of(DataComponents.DAMAGE, 0x01020304), Set.of(DataComponents.RARITY)));
        return out;
      }
      if (raw == Int2ObjectMap.class) {
        Int2ObjectMap<HashedStack> filled = new Int2ObjectOpenHashMap<>();
        filled.put(37, hashed(Map.of(), Set.of()));
        Map<String, Object> out = new LinkedHashMap<>();
        out.put("empty", new Int2ObjectOpenHashMap<>());
        out.put("one", filled);
        return out;
      }
      if (raw == MessageSignature.class) {
        byte[] bytes = new byte[256];
        Arrays.fill(bytes, (byte) 0x5A);
        return list(new MessageSignature(bytes));
      }
      if (raw == Abilities.class) {
        Map<String, Object> out = new LinkedHashMap<>();
        Abilities walking = new Abilities();
        Abilities flying = new Abilities();
        flying.flying = true;
        out.put("walking", walking);
        out.put("flying", flying);
        return out;
      }
      if (raw == CustomPacketPayload.class) {
        Map<String, Object> out = new LinkedHashMap<>();
        out.put("brand", new BrandPayload("vanilla"));
        // begin 26.4 only
        out.put("mod_list empty", ModListPayload.createClient());
        out.put(
            "mod_list",
            new ModListPayload(
                Map.of(Identifier.parse("plank:mod"), new PropertyMap(Map.of(Identifier.parse("plank:version"), "1")))));
        // end 26.4 only
        return out;
      }
      if (raw == CustomQueryAnswerPayload.class) {
        Map<String, Object> out = new LinkedHashMap<>();
        out.put("null", null);
        return out;
      }
      if (raw == OptionalInt.class) {
        return list(OptionalInt.empty(), OptionalInt.of(0), OptionalInt.of(1234));
      }
      if (raw == Optional.class) {
        Map<String, Object> out = new LinkedHashMap<>();
        out.put("none", Optional.empty());
        for (var value : choices(argument(type, 0), index, name).entrySet()) {
          out.put("some " + value.getKey(), Optional.of(value.getValue()));
        }
        return out;
      }
      if (raw == Holder.class) {
        Registry<MobEffect> effects = this.registries.lookupOrThrow(Registries.MOB_EFFECT);
        Map<String, Object> out = new LinkedHashMap<>();
        effects.asHolderIdMap().forEach(h -> out.put(print(h), h));
        return out;
      }
      if (raw == ResourceKey.class) {
        return list(
            name.equals("gameRuleKey")
                ? BuiltInRegistries.GAME_RULE.getResourceKey(GameRules.KEEP_INVENTORY).orElseThrow()
                : ResourceKey.create(Registries.TEST_INSTANCE, Identifier.parse("plank:test")));
      }
      if (raw == DebugSubscription.class) {
        Map<String, Object> out = new LinkedHashMap<>();
        BuiltInRegistries.DEBUG_SUBSCRIPTION.forEach(s -> out.put(print(s), s));
        return out;
      }
      if (raw == List.class || raw == Set.class) {
        Collection<Object> all = choices(argument(type, 0), index, name).values();
        Map<String, Object> out = new LinkedHashMap<>();
        boolean set = raw == Set.class;
        if (name.equals("lines")) {
          out.put("four", List.of("one", "two", "", "four"));
          return out;
        }
        out.put("first", set ? Set.of(all.iterator().next()) : List.of(all.iterator().next()));
        out.put("empty", set ? Set.of() : List.of());
        if (set) {
          int position = 0;
          for (Object element : all) {
            out.put("element " + position++, Set.of(element));
          }
        } else if (all.size() > 1) {
          out.put("all", new ArrayList<>(all));
        }
        return out;
      }
      if (raw.isEnum()) {
        Map<String, Object> out = new LinkedHashMap<>();
        for (Object constant : raw.getEnumConstants()) {
          out.put(((Enum<?>) constant).name(), constant);
        }
        return out;
      }
      if (raw.getName().startsWith("net.minecraft.")) {
        return composite(raw);
      }
      throw new IllegalStateException("no values for " + type + " " + name);
    }

    HashedStack hashed(final Map<DataComponentType<?>, Integer> added, final Set<DataComponentType<?>> removed) {
      return new HashedStack.ActualItem(
          BuiltInRegistries.ITEM.wrapAsHolder(Items.STONE), 5, new HashedPatchMap(added, removed));
    }

    static Type argument(final Type type, final int index) {
      return ((ParameterizedType) type).getActualTypeArguments()[index];
    }
  }

  /**
   * The default components of every item as the network codec writes them: item, component type and
   * the bytes of the type id and the value.
   */
  static void defaultComponents(final Path out, final RegistryAccess registries) throws Exception {
    try (PrintWriter writer = new PrintWriter(Files.newBufferedWriter(out, StandardCharsets.UTF_8))) {
      for (var pending : BuiltInRegistries.DATA_COMPONENT_INITIALIZERS.build(registries)) {
        if (!pending.key().identifier().getPath().equals("item")) {
          continue;
        }
        pending.forEach(
            (element, components) -> {
              for (TypedDataComponent<?> component : components) {
                RegistryFriendlyByteBuf buf = RegistryFriendlyByteBuf.decorator(registries).apply(Unpooled.buffer());
                String hex;
                try {
                  TypedDataComponent.STREAM_CODEC.encode(buf, component);
                  hex = HEX.formatHex(bytes(buf));
                } catch (RuntimeException error) {
                  hex = "error " + describeError(error);
                }
                writer.println(
                    element.key().identifier()
                        + "\t"
                        + BuiltInRegistries.DATA_COMPONENT_TYPE.getKey(component.type())
                        + "\t"
                        + hex);
              }
            });
      }
    }
  }

  // begin 26.4 only
  // ---------------------------------------------------------------------------------------------
  // Command tree
  // ---------------------------------------------------------------------------------------------

  /**
   * The dedicated server's own command tree as its `commands` packet describes it: one line per
   * node with the path, the kind, whether it is executable and restricted, the encoded argument
   * type (registry id and properties), the encoded suggestion type and the redirect target.
   * `packet-serverbound` writes Plank's tree in the same form.
   */
  static void commandTree(final Path out, final RegistryAccess registries) throws Exception {
    Commands commands =
        Commands.createVanilla(
            Commands.CommandSelection.DEDICATED, CommandBuildContext.simple(FeatureFlags.DEFAULT_FLAGS));
    Field dispatcher = CommandBox.class.getDeclaredField("dispatcher");
    dispatcher.setAccessible(true);
    CommandNode<?> root = ((CommandDispatcher<?>) dispatcher.get(commands.suggestionBox())).getRoot();
    try (PrintWriter writer = new PrintWriter(Files.newBufferedWriter(out, StandardCharsets.UTF_8))) {
      for (CommandNode<?> child : root.getChildren()) {
        commandNode(writer, "", child, registries);
      }
    }
  }

  static void commandNode(
      final PrintWriter writer, final String parent, final CommandNode<?> node, final RegistryAccess registries)
      throws Exception {
    String path = parent.isEmpty() ? node.getName() : parent + " " + node.getName();
    var restricted = CommandBox.class.getDeclaredMethod("canNodeRun", CommandNode.class, PermissionSetSupplier.class);
    restricted.setAccessible(true);
    PermissionSetSupplier nobody = () -> PermissionSet.NO_PERMISSIONS;
    String type = "-";
    String suggestions = "-";
    if (node instanceof ArgumentCommandNode<?, ?> argument) {
      RegistryFriendlyByteBuf buf = RegistryFriendlyByteBuf.decorator(registries).apply(Unpooled.buffer());
      SerializableArgumentTypes.STREAM_CODEC.encode(buf, SerializableArgument.unwrapOrThrow(argument.getType()));
      type = HEX.formatHex(bytes(buf));
      if (argument.getCustomSuggestions() != null) {
        buf = RegistryFriendlyByteBuf.decorator(registries).apply(Unpooled.buffer());
        SerializableSuggestionTypes.STREAM_CODEC.encode(
            buf, CustomSuggestion.unwrapOrThrow(argument.getCustomSuggestions()).serializable());
        suggestions = HEX.formatHex(bytes(buf));
      }
    }
    writer.println(
        String.join(
            "\t",
            path,
            node instanceof ArgumentCommandNode<?, ?> ? "argument" : "literal",
            node.getCommand() != null ? "executable" : "-",
            (boolean) restricted.invoke(null, node, nobody) ? "-" : "restricted",
            type,
            suggestions,
            node.getRedirect() == null ? "-" : "redirect " + node.getRedirect().getName()));
    for (CommandNode<?> child : node.getChildren()) {
      commandNode(writer, path, child, registries);
    }
  }

  // end 26.4 only

  static Class<?> raw(final Type type) {
    if (type instanceof Class<?> c) {
      return c;
    }
    if (type instanceof ParameterizedType p) {
      return (Class<?>) p.getRawType();
    }
    if (type instanceof WildcardType w) {
      return raw(w.getUpperBounds()[0]);
    }
    if (type instanceof java.lang.reflect.GenericArrayType) {
      return Object[].class;
    }
    throw new IllegalStateException("type " + type);
  }

  // ---------------------------------------------------------------------------------------------
  // Session crypto
  // ---------------------------------------------------------------------------------------------

  static final String CLIENT_PUBLIC = "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a";

  static PublicKey xdhPublic(final String raw) throws Exception {
    return KeyFactory.getInstance("XDH")
        .generatePublic(new X509EncodedKeySpec(HEX.parseHex("302a300506032b656e032100" + raw)));
  }

  static PrivateKey xdhPrivate(final String raw) throws Exception {
    return KeyFactory.getInstance("XDH")
        .generatePrivate(new PKCS8EncodedKeySpec(HEX.parseHex("302e020100300506032b656e04220420" + raw)));
  }

  // begin 26.4 only
  /**
   * The official derivation for fixed private keys: what both ends compute after the key
   * exchange, for names and salts with edge cases.
   */
  static void crypto(final Path out) throws Exception {
    String serverPrivate = "5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb";
    // The public half of the server key, from RFC 7748's test keys.
    String serverPublic = "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f";
    KeyPair server = new KeyPair(xdhPublic(serverPublic), xdhPrivate(serverPrivate));
    try (PrintWriter writer = new PrintWriter(Files.newBufferedWriter(out, StandardCharsets.UTF_8))) {
      for (long salt : new long[] {0L, 1L, -1L, 0x0123456789ABCDEFL, Long.MIN_VALUE}) {
        for (String name : List.of("Steve", "a", "Player_16_chars_")) {
          SessionKeyExchange exchange =
              new SessionKeyExchange(
                  new SessionCommonInfo(778, salt, salt >= 0), SessionKeyExchange.DEFAULT_SERVER_SIDE, "server", server);
          SessionKeys keys = exchange.createSessionKeys(new PublicPeerInfo(xdhPublic(CLIENT_PUBLIC), name));
          byte[] integrity = keys.computeIntegrityDigest();
          StreamCryptoUtils.IVPair ivs = new StreamCryptoUtils.IVGenerator(integrity).generatePair();
          byte[] plain = new byte[40];
          for (int i = 0; i < plain.length; i++) {
            plain[i] = (byte) (i * 5);
          }
          byte[] toClient =
              StreamCryptoUtils.getCipher(1, keys.outboundStreamKey(SessionKeyExchange.DEFAULT_SERVER_SIDE), ivs.serverToClient())
                  .update(plain);
          byte[] toServer =
              StreamCryptoUtils.getCipher(1, keys.inboundStreamKey(SessionKeyExchange.DEFAULT_SERVER_SIDE), ivs.clientToServer())
                  .update(plain);
          writer.println(
              "{\"salt\":\"" + salt + "\",\"name\":\"" + name + "\",\"authenticate\":" + (salt >= 0) + ",\"server_private\":\"" + serverPrivate
                  + "\",\"client_public\":\"" + CLIENT_PUBLIC
                  + "\",\"integrity\":\"" + HEX.formatHex(integrity)
                  + "\",\"digest\":\"" + keys.computeKeysAuthenticationDigest()
                  + "\",\"to_client\":\"" + HEX.formatHex(toClient)
                  + "\",\"to_server\":\"" + HEX.formatHex(toServer) + "\"}");
        }
      }
    }
  }

  // ---------------------------------------------------------------------------------------------
  // Helpers
  // ---------------------------------------------------------------------------------------------

  // end 26.4 only

  static byte[] bytes(final ByteBuf buf) {
    byte[] bytes = new byte[buf.readableBytes()];
    buf.getBytes(buf.readerIndex(), bytes);
    return bytes;
  }

  /** What the number in a level event stands for, when it is an id: a song or a block state. */
  static String levelEventData(final Object packet) {
    if (!(packet instanceof net.minecraft.network.protocol.game.ClientboundLevelEventPacket event)) {
      return "";
    }
    return switch (event.getType()) {
      case 1010 -> {
        Object song = songs.byId(event.getData());
        yield " Song{" + (song == null ? "none" : NAMES.get(song)) + "}";
      }
      case 2001, 2014, 3008 ->
          " " + net.minecraft.world.level.block.Block.stateById(event.getData());
      default -> "";
    };
  }

  /** A payload of a channel the client does not know: it skips the contents, so nothing is left to compare. */
  static boolean discarded(final Object packet) {
    return packet instanceof net.minecraft.network.protocol.common.ClientboundCustomPayloadPacket custom
            && custom.payload() instanceof DiscardedPayload
        || packet instanceof net.minecraft.network.protocol.login.ClientboundCustomQueryPacket query
            && query.payload() instanceof net.minecraft.network.protocol.login.custom.DiscardedQueryPayload;
  }

  /** Whether two different encodings hold the same bytes in another order. */
  static boolean reordered(final byte[] one, final byte[] other) {
    if (one.length != other.length || Arrays.equals(one, other)) {
      return false;
    }
    byte[] a = one.clone();
    byte[] b = other.clone();
    Arrays.sort(a);
    Arrays.sort(b);
    return Arrays.equals(a, b);
  }

  /** Where two encodings differ, with a few bytes of context from each. */
  static String difference(final byte[] plank, final byte[] vanilla) {
    int at = 0;
    int shared = Math.min(plank.length, vanilla.length);
    while (at < shared && plank[at] == vanilla[at]) {
      at++;
    }
    String around = at + " (plank " + hex(plank, at, at + 8) + ", vanilla " + hex(vanilla, at, at + 8) + ")";
    return plank.length == vanilla.length ? around : around + ", lengths " + plank.length + " vs " + vanilla.length;
  }

  static String hex(final byte[] bytes, final int from, final int to) {
    return from >= bytes.length ? "" : HEX.formatHex(Arrays.copyOfRange(bytes, from, Math.min(to, bytes.length)));
  }

  static String describeError(final Throwable error) {
    StringBuilder text = new StringBuilder(error.toString());
    Throwable cause = error.getCause();
    for (int i = 0; cause != null && i < 6; i++) {
      text.append(" <- ").append(cause);
      cause = cause.getCause();
    }
    return text.toString();
  }

  static String shorten(final String text, final int limit) {
    String flat = text == null ? "" : text.replaceAll("\\s+", " ").trim();
    return flat.length() > limit ? flat.substring(0, limit) + "..." : flat;
  }

  static int readVarInt(final byte[] bytes) {
    int value = 0;
    for (int i = 0; i < Math.min(5, bytes.length); i++) {
      value |= (bytes[i] & 0x7F) << (7 * i);
      if ((bytes[i] & 0x80) == 0) {
        return value;
      }
    }
    return -1;
  }

  static String json(final Stat stat) {
    return "{\"state\":\"" + STATES[stat.state] + "\",\"id\":" + stat.id + ",\"packet\":\"" + escape(stat.name)
        + "\",\"count\":" + stat.count + ",\"errors\":" + stat.errors + ",\"trailing\":" + stat.trailing
        + ",\"warnings\":" + stat.warnings + ",\"names\":" + stat.names + ",\"reordered\":" + stat.reordered
        + ",\"first_error\":" + example(stat.firstError) + ",\"first_warning\":" + example(stat.firstWarning) + "}";
  }

  static String example(final String[] example) {
    return example == null
        ? "null"
        : "{\"hex\":\"" + shorten(example[0], 400) + "\",\"message\":\"" + escape(example[1]) + "\"}";
  }

  static String escape(final String text) {
    StringBuilder out = new StringBuilder(text.length() + 8);
    for (int i = 0; i < text.length(); i++) {
      char c = text.charAt(i);
      if (c == '"' || c == '\\') {
        out.append('\\').append(c);
      } else if (c < 0x20) {
        out.append(String.format("\\u%04x", (int) c));
      } else {
        out.append(c);
      }
    }
    return out.toString();
  }
}
