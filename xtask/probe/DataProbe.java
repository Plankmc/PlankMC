// Plank's data probe (ADR 0013). It bootstraps the vanilla server's registries, then asks the
// game for facts that the built-in data generator does not report (block physics, shapes, light
// properties, sound types, item <-> block links) by calling public methods with an empty level at
// the origin, and prints them as JSON. It is Plank's own code; only the data it prints is used.
//
// `cargo xtask extract-data` runs it in an `eclipse-temurin:25-jdk` container against the cached
// server jar (the inner jar under `versions/` plus the bundler's `libraries/`):
//
//   java -cp <inner jar>:<libraries...> DataProbe.java <out.json>
//
// `xtask/src/probe.rs` verifies and compacts the output into `data/<version>/`.
//
// Output (`out.json`): `sound_types` (every block sound set in registry order in 26.4, or every
// `SoundType` constant in declaration order in 26.3, then any other instance a state uses),
// `shapes` (distinct box lists, optimized, in block units),
// `blocks` (in registry order, each with its states in state id order) and `items` (in registry
// order). A state is `dynamic` when its shapes depend on more than the state: bit 1 the block is
// marked as having a dynamic shape, bit 2 it has a random offset (shapes are reported without the
// offset), bit 4 a shape query or the redstone conductor predicate read the level, bit 8 a shape
// query consulted the collision context or gave a different answer for a non-empty context.
//
// Redstone and fluid facts (M9): per state the legacy `isSolid` (force flags included),
// `isRedstoneConductor` at the origin of the empty level, `isSignalSource` and
// `hasAnalogOutputSignal`; per block the `liquid` property.
//
// Fire and weathering facts (M9b): per state the fire block's ignite and burn odds (its table read
// through the fire block's own per-state accessors, so a waterlogged state reports 0) and
// `ignitedByLava`; per block the next weathering stage of a copper block (`WeatheringCopper`'s
// map, absent for the last stage and for waxed blocks).
//
// Entity facts (M10, D12 and D44): per block its movement floats (friction, speed and jump
// factors, fall-distance reduction, bounce restitution); per state `isSuffocating`;
// `block_experience`, the experience a broken block drops (`spawnAfterBreak` run twice on a probing
// server level whose random answers every draw with its lowest, then its highest value: the draws
// it made and the amounts it awarded); `attributes` (default, range, syncable, sentiment);
// `entity_types` (dimensions, tracking, flags, category, Spigot's tracking-range class and Paper's
// activation type derived from the entity class, the default attribute supplier); `entity_data`
// (per entity class the synched data accessors it declares: index, serializer, default value read
// from an entity built on the probing level, or, when the type cannot be built there, from
// `defineSynchedData` run on an unconstructed instance); `player_poses`; `mob_effects` (category,
// colour, blend durations, particle, sound, attribute modifiers) and `potions` (their effects).

import java.lang.reflect.Field;
import java.lang.reflect.InvocationHandler;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
import java.lang.reflect.Proxy;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.lang.reflect.ParameterizedType;
import java.lang.reflect.Type;
import java.util.ArrayList;
import java.util.Collection;
import java.util.HashMap;
import java.util.IdentityHashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Optional;
import java.util.OptionalInt;
import java.util.function.Predicate;
import java.util.stream.Stream;

import net.minecraft.SharedConstants;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Holder;
import net.minecraft.core.HolderLookup;
import net.minecraft.core.LayeredRegistryAccess;
import net.minecraft.core.Registry;
import net.minecraft.core.Rotations;
import net.minecraft.core.particles.ParticleOptions;
import net.minecraft.network.chat.Component;
import net.minecraft.network.syncher.EntityDataAccessor;
import net.minecraft.network.syncher.EntityDataSerializer;
import net.minecraft.network.syncher.EntityDataSerializers;
import net.minecraft.network.syncher.SynchedEntityData;
import net.minecraft.resources.RegistryDataLoader;
import net.minecraft.resources.ResourceKey;
import net.minecraft.sounds.SoundEvent;
import net.minecraft.server.RegistryLayer;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.server.packs.PackResources;
import net.minecraft.server.packs.PackType;
import net.minecraft.server.packs.repository.ServerPacksSource;
import net.minecraft.server.packs.resources.MultiPackResourceManager;
import net.minecraft.tags.TagLoader;
import net.minecraft.util.RandomSource;
import net.minecraft.world.effect.MobEffect;
import net.minecraft.world.effect.MobEffectInstance;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.EntityDimensions;
import net.minecraft.world.entity.EntitySpawnReason;
import net.minecraft.world.entity.EntityType;
import net.minecraft.world.entity.EntityTypes;
import net.minecraft.world.entity.ExperienceOrb;
import net.minecraft.world.entity.LivingEntity;
import net.minecraft.world.entity.Pose;
import net.minecraft.world.entity.ai.attributes.Attribute;
import net.minecraft.world.entity.ai.attributes.AttributeModifier;
import net.minecraft.world.entity.ai.attributes.AttributeSupplier;
import net.minecraft.world.entity.ai.attributes.DefaultAttributes;
import net.minecraft.world.entity.ai.attributes.RangedAttribute;
import net.minecraft.world.flag.FeatureFlagSet;
import net.minecraft.world.flag.FeatureFlags;
import net.minecraft.world.item.alchemy.Potion;
import net.minecraft.world.level.entity.EntityTypeTest;
import net.minecraft.world.level.gamerules.GameRules;
import net.minecraft.core.component.DataComponentInitializers;
import net.minecraft.core.Direction;
import net.minecraft.core.RegistryAccess;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.data.registries.VanillaRegistries;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.item.BlockItem;
import net.minecraft.world.item.Item;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.ItemStackTemplate;
import net.minecraft.world.level.CollisionGetter;
import net.minecraft.world.level.LevelReader;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.FireBlock;
import net.minecraft.world.level.block.SupportType;
import net.minecraft.world.level.block.WeatheringCopper;
import net.minecraft.world.level.block.entity.BlockEntityType;
import net.minecraft.world.level.block.state.BlockBehaviour;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.material.FluidState;
import net.minecraft.world.level.material.Fluids;
import net.minecraft.world.phys.AABB;
import net.minecraft.world.phys.Vec3;
import net.minecraft.world.phys.shapes.CollisionContext;
import net.minecraft.world.phys.shapes.VoxelShape;

public class DataProbe {
  static final BlockPos ORIGIN = BlockPos.ZERO;
  /** A second position, to tell shapes moved by a random offset (offsets differ here). */
  static final BlockPos SECOND = new BlockPos(5, 0, 11);
  static final Direction[] DIRECTIONS = Direction.values();
  static final SupportType[] SUPPORT_TYPES = SupportType.values();

  /** The built-in registries, for the few clone items that look blocks up by key. */
  static RegistryAccess REGISTRIES;

  /** The fire block's per-state ignite and burn odds (private accessors, read by reflection). */
  static Method IGNITE_ODDS;
  static Method BURN_ODDS;

  /** Set when the probing level answered a read (anything but its height). */
  static boolean levelRead;

  /** An empty level at the origin: air everywhere, no block entities, records reads. */
  static final LevelReader LEVEL = (LevelReader) Proxy.newProxyInstance(
      DataProbe.class.getClassLoader(), new Class<?>[] {LevelReader.class}, new EmptyLevel());

  static final class EmptyLevel implements InvocationHandler {
    @Override
    public Object invoke(Object proxy, Method method, Object[] args) throws Throwable {
      String name = method.getName();
      switch (name) {
        case "getMinY": return -64;
        case "getHeight": return 384;
        case "hashCode": return System.identityHashCode(proxy);
        case "equals": return proxy == args[0];
        case "toString": return "DataProbe.EmptyLevel";
        case "registryAccess": return REGISTRIES;
        default: break;
      }
      if (method.isDefault()) {
        return InvocationHandler.invokeDefault(proxy, method, args);
      }
      levelRead = true;
      switch (name) {
        case "getBlockState": return Blocks.AIR.defaultBlockState();
        case "getFluidState": return Fluids.EMPTY.defaultFluidState();
        default: break;
      }
      Class<?> type = method.getReturnType();
      if (type == boolean.class) return false;
      if (type == int.class) return 0;
      if (type == long.class) return 0L;
      if (type == float.class) return 0f;
      if (type == double.class) return 0d;
      return null;
    }
  }

  /** Answers like `CollisionContext.empty()` but records that it was consulted. */
  static boolean contextRead;

  static final class RecordingContext implements CollisionContext {
    final CollisionContext inner = CollisionContext.empty();

    @Override public boolean isDescending() { contextRead = true; return inner.isDescending(); }
    @Override public boolean isAbove(VoxelShape shape, BlockPos pos, boolean defaultValue) {
      contextRead = true; return inner.isAbove(shape, pos, defaultValue);
    }
    @Override public boolean isHoldingItem(Item item) {
      contextRead = true; return inner.isHoldingItem(item);
    }
    @Override public boolean alwaysCollideWithFluid() {
      contextRead = true; return inner.alwaysCollideWithFluid();
    }
    @Override public boolean canStandOnFluid(FluidState above, FluidState fluid) {
      contextRead = true; return inner.canStandOnFluid(above, fluid);
    }
    @Override public VoxelShape getCollisionShape(BlockState state, CollisionGetter getter, BlockPos pos) {
      contextRead = true; return inner.getCollisionShape(state, getter, pos);
    }
    @Override public boolean isPlacement() { contextRead = true; return inner.isPlacement(); }
  }

  // -------------------------------------------------------------------------------------------

  final StringBuilder out = new StringBuilder(1 << 24);
  final Map<String, Integer> shapeIds = new HashMap<>();
  final List<String> shapes = new ArrayList<>();
  /**
   * Sound entries by identity: a {@code ResourceKey<BlockSoundSet>} in 26.4, a {@code SoundType}
   * in 26.3 (the class exists in only one version each, so both are handled as {@code Object}).
   */
  final Map<Object, Integer> soundIds = new HashMap<>();
  final List<String> soundNames = new ArrayList<>();
  final List<Object> sounds = new ArrayList<>();
  /** 26.4's {@code BlockSoundSet} class, or null in 26.3 (which has {@code SoundType}). */
  Class<?> blockSoundSet;
  /** The id of the synthetic entry for a state without a sound set, or -1. */
  int emptySound = -1;

  public static void main(String[] args) throws Exception {
    if (args.length != 1) {
      System.err.println("usage: DataProbe <out.json>");
      System.exit(2);
    }
    SharedConstants.tryDetectVersion();
    Bootstrap.bootStrap();
    // Item stacks need their default components, which are bound against the world registries
    // (the generator's component report builds them the same way).
    BuiltInRegistries.DATA_COMPONENT_INITIALIZERS
        .build(VanillaRegistries.createWorldLookup())
        .forEach(DataComponentInitializers.PendingComponents::apply);
    REGISTRIES = RegistryAccess.fromRegistryOfRegistries(BuiltInRegistries.REGISTRY);
    IGNITE_ODDS = FireBlock.class.getDeclaredMethod("getIgniteOdds", BlockState.class);
    IGNITE_ODDS.setAccessible(true);
    BURN_ODDS = FireBlock.class.getDeclaredMethod("getBurnOdds", BlockState.class);
    BURN_ODDS.setAccessible(true);
    DataProbe probe = new DataProbe();
    probe.run();
    Files.writeString(Path.of(args[0]), probe.out, StandardCharsets.UTF_8);
  }

  void run() throws Exception {
    // The data-driven registries and bound tags: the entity sections build entities and break
    // blocks on the probing server level, and `isSuffocating` reads `#causes_suffocation`. No
    // other block fact depends on tags (checked when this was added: binding them changed only
    // `suffocating`).
    FULL_REGISTRIES = loadFullRegistries();
    collectSoundTypes();
    out.append("{\"version\":").append(str(SharedConstants.getCurrentVersion().name()));
    out.append(",\n\"blocks\":[\n");
    boolean first = true;
    for (Block block : BuiltInRegistries.BLOCK) {
      if (!first) out.append(",\n");
      first = false;
      block(block);
    }
    out.append("\n],\n\"items\":[\n");
    first = true;
    for (Item item : BuiltInRegistries.ITEM) {
      if (!first) out.append(",\n");
      first = false;
      item(item);
    }
    out.append("\n],\n\"sound_types\":[\n");
    for (int i = 0; i < sounds.size(); i++) {
      if (i > 0) out.append(",\n");
      Object s = sounds.get(i);
      out.append("{\"name\":").append(str(soundNames.get(i)))
          .append(",\"volume\":").append(soundField(s, "volume", "getVolume"))
          .append(",\"pitch\":").append(soundField(s, "pitch", "getPitch"))
          .append(",\"break\":").append(str(soundEvent(soundField(s, "breakSound", "getBreakSound"))))
          .append(",\"step\":").append(str(soundEvent(soundField(s, "stepSound", "getStepSound"))))
          .append(",\"place\":").append(str(soundEvent(soundField(s, "placeSound", "getPlaceSound"))))
          .append(",\"hit\":").append(str(soundEvent(soundField(s, "hitSound", "getHitSound"))))
          .append(",\"fall\":").append(str(soundEvent(soundField(s, "fallSound", "getFallSound"))))
          .append('}');
    }
    out.append("\n],\n\"shapes\":[\n");
    for (int i = 0; i < shapes.size(); i++) {
      if (i > 0) out.append(",\n");
      out.append(shapes.get(i));
    }
    out.append("\n]");
    blockExperience();
    attributes();
    entityTypes();
    mobData();
    mobEffects();
    potions();
    out.append("}\n");
  }

  /** The name of the constant of `holder` (an interface or class with public static fields) holding `value`. */
  static String constantName(Class<?> holder, Object value) throws Exception {
    for (Field field : holder.getFields()) {
      if (Modifier.isStatic(field.getModifiers()) && field.get(null) == value) return field.getName();
    }
    throw new IllegalStateException("no constant of " + holder.getSimpleName() + " holds " + value);
  }

  /** The no-argument or one-argument method `name` declared by `from` or a superclass. */
  static Method findMethod(Class<?> from, String name, Class<?>... params) throws Exception {
    for (Class<?> c = from; c != null; c = c.getSuperclass()) {
      try {
        Method m = c.getDeclaredMethod(name, params);
        m.setAccessible(true);
        return m;
      } catch (NoSuchMethodException e) {
        // Keep looking in the superclass.
      }
    }
    throw new NoSuchMethodException(from.getName() + "." + name);
  }

  static String soundName(Object sound) {
    return sound == null ? "null" : str(((net.minecraft.sounds.SoundEvent) sound).location().toString());
  }

  /**
   * Mob data (M11a DP): the mob category constants, the spawn placement type and heightmap of every
   * entity type with a `SpawnPlacements` registration, and the ambient, hurt and death sounds of every
   * living type that can be built on the probing level.
   */
  void mobData() throws Exception {
    out.append(",\n\"mob_categories\":[\n");
    boolean first = true;
    for (net.minecraft.world.entity.MobCategory c : net.minecraft.world.entity.MobCategory.values()) {
      if (!first) out.append(",\n");
      first = false;
      out.append("{\"name\":").append(str(c.getName()))
          .append(",\"max\":").append(c.getMaxInstancesPerChunk())
          .append(",\"friendly\":").append(c.isFriendly())
          .append(",\"persistent\":").append(c.isPersistent())
          .append(",\"despawn_distance\":").append(c.getDespawnDistance())
          .append(",\"no_despawn_distance\":").append(c.getNoDespawnDistance())
          .append('}');
    }
    out.append("\n]");

    Field dataByType = net.minecraft.world.entity.SpawnPlacements.class.getDeclaredField("DATA_BY_TYPE");
    dataByType.setAccessible(true);
    Map<?, ?> registered = (Map<?, ?>) dataByType.get(null);
    out.append(",\n\"spawn_placements\":[\n");
    first = true;
    for (EntityType<?> type : BuiltInRegistries.ENTITY_TYPE) {
      if (!registered.containsKey(type)) continue;
      if (!first) out.append(",\n");
      first = false;
      out.append("{\"type\":").append(str(BuiltInRegistries.ENTITY_TYPE.getKey(type).toString()))
          .append(",\"placement\":").append(str(constantName(
              net.minecraft.world.entity.SpawnPlacementTypes.class,
              net.minecraft.world.entity.SpawnPlacements.getPlacementType(type))))
          .append(",\"heightmap\":").append(str(
              net.minecraft.world.entity.SpawnPlacements.getHeightmapType(type).name()))
          .append('}');
    }
    out.append("\n]");

    ServerLevel level = probeLevel();
    Method ambient = findMethod(net.minecraft.world.entity.Mob.class, "getAmbientSound");
    Method hurt = findMethod(LivingEntity.class, "getHurtSound", net.minecraft.world.damagesource.DamageSource.class);
    Method death = findMethod(LivingEntity.class, "getDeathSound");
    net.minecraft.world.damagesource.DamageSource source =
        new net.minecraft.world.damagesource.DamageSources(FULL_REGISTRIES).generic();
    Map<EntityType<?>, Class<?>> classes = entityClasses();
    Field levelField = Entity.class.getDeclaredField("level");
    levelField.setAccessible(true);
    Field randomField = Entity.class.getDeclaredField("random");
    randomField.setAccessible(true);
    out.append(",\n\"mob_sounds\":[\n");
    first = true;
    List<String> skipped = new ArrayList<>();
    for (EntityType<?> type : BuiltInRegistries.ENTITY_TYPE) {
      String name = BuiltInRegistries.ENTITY_TYPE.getKey(type).toString();
      if (!DefaultAttributes.hasSupplier(type) || type == EntityTypes.PLAYER) continue;
      Entity entity;
      try {
        entity = type.create(level, EntitySpawnReason.LOAD);
      } catch (Throwable e) {
        entity = null;
      }
      if (!(entity instanceof LivingEntity)) {
        // Most mobs cannot be built on the probing level: ask an instance whose constructors
        // never ran (its level and random set), which answers for the types whose sounds are
        // constants. Types whose sounds read their own state fail below and are left out.
        try {
          Entity instance = (Entity) allocate(classes.get(type));
          levelField.set(instance, level);
          randomField.set(instance, RandomSource.create(0));
          entity = instance;
        } catch (Throwable e) {
          skipped.add(name + " (" + e + ")");
          continue;
        }
      }
      LivingEntity living = (LivingEntity) entity;
      try {
        String a = living instanceof net.minecraft.world.entity.Mob ? soundName(ambient.invoke(living)) : "null";
        String h = soundName(hurt.invoke(living, source));
        String d = soundName(death.invoke(living));
        if (!first) out.append(",\n");
        first = false;
        out.append("{\"type\":").append(str(name))
            .append(",\"ambient\":").append(a)
            .append(",\"hurt\":").append(h)
            .append(",\"death\":").append(d)
            .append('}');
      } catch (Throwable e) {
        skipped.add(name + " (" + e + ")");
      }
    }
    out.append("\n]");
    System.err.println("DataProbe: living types without probed sounds: " + skipped);
  }

  /** A field of a sound entry: 26.4's record accessor, else 26.3's getter. */
  static Object soundField(Object sound, String accessor, String getter) throws Exception {
    try {
      return sound.getClass().getMethod(accessor).invoke(sound);
    } catch (NoSuchMethodException e) {
      return sound.getClass().getMethod(getter).invoke(sound);
    }
  }

  /** The sound event of a sound field, or "" when the set has none (26.4 holds an optional). */
  static String soundEvent(Object value) {
    if (value instanceof java.util.Optional<?> optional) {
      return optional
          .map(h -> ((Holder<?>) h).value())
          .map(v -> ((SoundEvent) v).location().toString())
          .orElse("");
    }
    return ((SoundEvent) value).location().toString();
  }

  /**
   * Every sound entry, in registry order: 26.4's data-driven block sound sets (which replaced
   * the {@code SoundType} constants), or in 26.3 the {@code SoundType} constants in declaration
   * order. The class that exists only in that version is reached by reflection, so this source
   * compiles against both server jars.
   */
  void collectSoundTypes() throws Exception {
    try {
      blockSoundSet = Class.forName("net.minecraft.world.level.block.sounds.BlockSoundSet");
    } catch (ClassNotFoundException e) {
      blockSoundSet = null;
    }
    if (blockSoundSet != null) {
      Object key = Class.forName("net.minecraft.core.registries.Registries")
          .getField("BLOCK_SOUND_SET").get(null);
      @SuppressWarnings({"unchecked", "rawtypes"})
      Registry<Object> registry = (Registry) FULL_REGISTRIES.lookupOrThrow((ResourceKey) key);
      for (Object set : registry) {
        ResourceKey<Object> setKey = registry.getResourceKey(set).orElseThrow();
        soundIds.put(setKey, sounds.size());
        soundNames.add(setKey.identifier().getPath());
        sounds.add(set);
      }
      return;
    }
    Class<?> soundType = Class.forName("net.minecraft.world.level.block.SoundType");
    for (Field field : soundType.getDeclaredFields()) {
      int mods = field.getModifiers();
      if (Modifier.isStatic(mods) && Modifier.isPublic(mods) && field.getType() == soundType) {
        Object type = field.get(null);
        if (!soundIds.containsKey(type)) {
          soundIds.put(type, sounds.size());
          soundNames.add(field.getName().toLowerCase(java.util.Locale.ROOT));
          sounds.add(type);
        }
      }
    }
  }

  /** The sound id of one state: 26.4's optional sound-set key, or 26.3's sound type. */
  int stateSound(BlockState state) throws Exception {
    try {
      return soundId(state.getClass().getMethod("getSounds").invoke(state));
    } catch (NoSuchMethodException e) {
      return soundId(state.getClass().getMethod("getSoundType").invoke(state));
    }
  }

  int soundId(Object keyOrType) throws Exception {
    if (blockSoundSet != null) {
      java.util.Optional<?> key = (java.util.Optional<?>) keyOrType;
      if (key.isEmpty()) {
        if (emptySound < 0) {
          emptySound = sounds.size();
          soundNames.add("empty");
          sounds.add(blockSoundSet.getField("EMPTY").get(null));
        }
        return emptySound;
      }
      Integer id = soundIds.get(key.get());
      if (id == null) {
        throw new IllegalStateException(
            "sound set not in the registry: " + ((ResourceKey<?>) key.get()).identifier());
      }
      return id;
    }
    Integer id = soundIds.get(keyOrType);
    if (id == null) {
      id = sounds.size();
      soundIds.put(keyOrType, id);
      soundNames.add("unnamed_" + id);
      sounds.add(keyOrType);
    }
    return id;
  }

  void block(Block block) throws Exception {
    BlockState def = block.defaultBlockState();
    String name = BuiltInRegistries.BLOCK.getKey(block).toString();
    String className = block.getClass().getName();
    className = className.substring(className.lastIndexOf('.') + 1);

    String blockEntity = null;
    for (BlockEntityType<?> type : BuiltInRegistries.BLOCK_ENTITY_TYPE) {
      if (type.isValid(def)) {
        if (blockEntity != null) throw new IllegalStateException(name + ": two block entity types");
        blockEntity = BuiltInRegistries.BLOCK_ENTITY_TYPE.getKey(type).toString();
      }
    }

    String clone;
    int cloneCount;
    boolean cloneData;
    try {
      ItemStack stack = def.getCloneItemStack(LEVEL, ORIGIN, false);
      clone = BuiltInRegistries.ITEM.getKey(stack.getItem()).toString();
      cloneCount = stack.getCount();
      cloneData = !stack.getComponentsPatch().isEmpty();
    } catch (RuntimeException e) {
      throw new IllegalStateException(name + ": clone item", e);
    }

    String offset = "none";
    float maxH = 0f;
    float maxV = 0f;
    if (def.hasOffsetFunction()) {
      offset = "xz";
      for (int x = 0; x < 64; x++) {
        for (int z = 0; z < 64; z++) {
          if (def.getOffset(new BlockPos(x * 7, 0, z * 13)).y != 0) offset = "xyz";
        }
      }
      maxH = invokeFloat(block, "getMaxHorizontalOffset");
      maxV = invokeFloat(block, "getMaxVerticalOffset");
    }

    out.append("{\"name\":").append(str(name))
        .append(",\"class\":").append(str(className))
        .append(",\"destroy_time\":").append(block.defaultDestroyTime())
        .append(",\"explosion_resistance\":").append(block.getExplosionResistance())
        .append(",\"requires_correct_tool\":").append(def.requiresCorrectToolForDrops())
        .append(",\"replaceable\":").append(def.canBeReplaced())
        .append(",\"item\":").append(str(BuiltInRegistries.ITEM.getKey(block.asItem()).toString()))
        .append(",\"clone_item\":").append(str(clone))
        .append(",\"clone_count\":").append(cloneCount)
        .append(",\"clone_has_data\":").append(cloneData)
        .append(",\"block_entity\":").append(blockEntity == null ? "null" : str(blockEntity))
        .append(",\"push_reaction\":").append(str(def.getPistonPushReaction().name().toLowerCase(java.util.Locale.ROOT)))
        .append(",\"instrument\":").append(str(def.instrument().getSerializedName()))
        .append(",\"offset\":").append(str(offset))
        .append(",\"max_horizontal_offset\":").append(maxH)
        .append(",\"max_vertical_offset\":").append(maxV)
        .append(",\"dynamic_shape\":").append(block.hasDynamicShape())
        .append(",\"liquid\":").append(liquid(name, block))
        .append(",\"weathering_next\":").append(weatheringNext(block))
        .append(",\"friction\":").append(block.getFriction())
        .append(",\"speed_factor\":").append(block.getSpeedFactor())
        .append(",\"jump_factor\":").append(block.getJumpFactor())
        .append(",\"fall_distance_reduction\":").append(block.getFallDistanceReduction())
        .append(",\"bounce_restitution\":").append(block.getBounceRestitution())
        .append(",\"first_state\":").append(Block.BLOCK_STATE_REGISTRY.getId(def) - stateIndex(block, def))
        .append(",\"states\":[");
    boolean first = true;
    for (BlockState state : block.getStateDefinition().getPossibleStates()) {
      if (!first) out.append(',');
      first = false;
      state(name, state);
    }
    out.append("]}");
  }

  /** The block's `liquid` property, which every state copies from the block's properties. */
  @SuppressWarnings("deprecation") // `liquid()` is marked legacy but still used by the game.
  static boolean liquid(String name, Block block) {
    boolean liquid = block.defaultBlockState().liquid();
    for (BlockState state : block.getStateDefinition().getPossibleStates()) {
      if (state.liquid() != liquid) throw new IllegalStateException(name + ": liquid differs by state");
    }
    return liquid;
  }

  /** The next weathering stage of `block` as a JSON string, or `null`. */
  static String weatheringNext(Block block) {
    Optional<Block> next = WeatheringCopper.getNext(block);
    return next.isPresent() ? str(BuiltInRegistries.BLOCK.getKey(next.get()).toString()) : "null";
  }

  static int stateIndex(Block block, BlockState state) {
    return block.getStateDefinition().getPossibleStates().indexOf(state);
  }

  static float invokeFloat(Object target, String method) throws Exception {
    Method m = BlockBehaviour.class.getDeclaredMethod(method);
    m.setAccessible(true);
    return (Float) m.invoke(target);
  }

  @SuppressWarnings("deprecation") // `isSolid()` is marked legacy but still used by the game.
  void state(String blockName, BlockState state) throws Exception {
    int id = Block.BLOCK_STATE_REGISTRY.getId(state);
    int dynamic = 0;
    if (state.getBlock().hasDynamicShape()) dynamic |= 1;
    if (state.hasOffsetFunction()) {
      dynamic |= 2;
      if (state.getOffset(ORIGIN).equals(state.getOffset(SECOND))) {
        throw new IllegalStateException(blockName + ": same random offset at both positions");
      }
    }

    levelRead = false;
    contextRead = false;
    VoxelShape collision = state.getCollisionShape(LEVEL, ORIGIN, CollisionContext.empty());
    VoxelShape outline = state.getShape(LEVEL, ORIGIN, CollisionContext.empty());
    VoxelShape support = state.getBlockSupportShape(LEVEL, ORIGIN);
    VoxelShape occlusion = state.getOcclusionShape();
    int sturdy = 0;
    for (Direction d : DIRECTIONS) {
      for (SupportType t : SUPPORT_TYPES) {
        if (state.isFaceSturdy(LEVEL, ORIGIN, d, t)) {
          sturdy |= 1 << (d.ordinal() * SUPPORT_TYPES.length + t.ordinal());
        }
      }
    }
    boolean fullCollision = state.isCollisionShapeFullBlock(LEVEL, ORIGIN);
    // The default predicate is the full collision test, which reads the level for shulker boxes
    // (their block entity decides the lid); the others are constants.
    boolean conductor = state.isRedstoneConductor(LEVEL, ORIGIN);
    boolean suffocating = state.isSuffocating(LEVEL, ORIGIN);
    if (levelRead) dynamic |= 4;
    RecordingContext context = new RecordingContext();
    VoxelShape collision2 = state.getCollisionShape(LEVEL, ORIGIN, context);
    VoxelShape outline2 = state.getShape(LEVEL, ORIGIN, context);
    if (contextRead || !boxes(collision2).equals(boxes(collision))
        || !boxes(outline2).equals(boxes(outline))) {
      dynamic |= 8;
    }

    FluidState fluid = state.getFluidState();
    FireBlock fire = (FireBlock) Blocks.FIRE;
    int igniteOdds = (Integer) IGNITE_ODDS.invoke(fire, state);
    int burnOdds = (Integer) BURN_ODDS.invoke(fire, state);
    out.append("{\"id\":").append(id)
        .append(",\"emission\":").append(state.getLightEmission())
        .append(",\"dampening\":").append(state.getLightDampening())
        .append(",\"can_occlude\":").append(state.canOcclude())
        .append(",\"use_shape_for_light_occlusion\":").append(state.useShapeForLightOcclusion())
        .append(",\"propagates_skylight_down\":").append(state.propagatesSkylightDown())
        .append(",\"solid_render\":").append(state.isSolidRender())
        .append(",\"fluid\":").append(str(BuiltInRegistries.FLUID.getKey(fluid.getType()).toString()))
        .append(",\"fluid_source\":").append(fluid.isSource())
        .append(",\"fluid_amount\":").append(fluid.getAmount())
        .append(",\"collision\":").append(shapeId(blockName, state, collision,
            state.getCollisionShape(LEVEL, SECOND, CollisionContext.empty())))
        .append(",\"outline\":").append(shapeId(blockName, state, outline,
            state.getShape(LEVEL, SECOND, CollisionContext.empty())))
        .append(",\"occlusion\":").append(shapeId(blockName, state, occlusion, occlusion))
        .append(",\"support\":").append(shapeId(blockName, state, support,
            state.getBlockSupportShape(LEVEL, SECOND)))
        .append(",\"sturdy\":").append(sturdy)
        .append(",\"full_collision\":").append(fullCollision)
        .append(",\"solid\":").append(state.isSolid())
        .append(",\"conductor\":").append(conductor)
        .append(",\"signal_source\":").append(state.isSignalSource())
        .append(",\"analog_output\":").append(state.hasAnalogOutputSignal())
        .append(",\"random_ticks\":").append(state.isRandomlyTicking())
        .append(",\"sound\":").append(stateSound(state))
        .append(",\"dynamic\":").append(dynamic)
        .append(",\"ignite_odds\":").append(igniteOdds)
        .append(",\"burn_odds\":").append(burnOdds)
        .append(",\"ignited_by_lava\":").append(state.ignitedByLava())
        .append(",\"suffocating\":").append(suffocating);
    if (state.canOcclude() && state.useShapeForLightOcclusion()) {
      out.append(",\"faces\":[");
      for (Direction d : DIRECTIONS) {
        if (d.ordinal() > 0) out.append(',');
        VoxelShape face = state.getFaceOcclusionShape(d);
        out.append(shapeId(blockName, state, face, face));
      }
      out.append(']');
    }
    out.append('}');
  }

  static String boxes(VoxelShape shape) {
    StringBuilder b = new StringBuilder("[");
    for (AABB box : shape.optimize().toAabbs()) {
      if (b.length() > 1) b.append(',');
      b.append('[').append(box.minX).append(',').append(box.minY).append(',').append(box.minZ)
          .append(',').append(box.maxX).append(',').append(box.maxY).append(',').append(box.maxZ)
          .append(']');
    }
    return b.append(']').toString();
  }

  /**
   * The id of a shape's box list, given the shape at the origin and at a second position. A
   * shape that differs between them includes the block's random offset: it is moved back by
   * each position's offset (to the 1/64 grid), and both results must agree.
   */
  int shapeId(String blockName, BlockState state, VoxelShape atOrigin, VoxelShape atSecond) {
    String key = boxes(atOrigin);
    if (!key.equals(boxes(atSecond))) {
      key = movedBack(atOrigin, state.getOffset(ORIGIN));
      if (!key.equals(movedBack(atSecond, state.getOffset(SECOND)))) {
        throw new IllegalStateException(blockName + ": shape changes with the position");
      }
    }
    Integer id = shapeIds.get(key);
    if (id == null) {
      id = shapes.size();
      shapeIds.put(key, id);
      shapes.add(key);
    }
    return id;
  }

  static String movedBack(VoxelShape shape, Vec3 offset) {
    VoxelShape back = shape.move(-offset.x, -offset.y, -offset.z);
    StringBuilder b = new StringBuilder("[");
    for (AABB box : back.optimize().toAabbs()) {
      if (b.length() > 1) b.append(',');
      b.append('[').append(snap(box.minX)).append(',').append(snap(box.minY)).append(',')
          .append(snap(box.minZ)).append(',').append(snap(box.maxX)).append(',')
          .append(snap(box.maxY)).append(',').append(snap(box.maxZ)).append(']');
    }
    return b.append(']').toString();
  }

  /** Rounds a coordinate moved back by a random offset to the 1/64 grid when it is that close. */
  static double snap(double v) {
    double r = Math.rint(v * 64) / 64;
    return Math.abs(r - v) < 1e-6 ? r : v;
  }

  void item(Item item) {
    String name = BuiltInRegistries.ITEM.getKey(item).toString();
    String block = item instanceof BlockItem bi
        ? BuiltInRegistries.BLOCK.getKey(bi.getBlock()).toString() : null;
    ItemStackTemplate remainder = item.getCraftingRemainder();
    out.append("{\"name\":").append(str(name))
        .append(",\"block\":").append(block == null ? "null" : str(block))
        .append(",\"remainder\":");
    if (remainder == null) {
      out.append("null");
    } else {
      out.append("{\"item\":").append(str(BuiltInRegistries.ITEM.getKey(remainder.item().value()).toString()))
          .append(",\"count\":").append(remainder.count())
          .append(",\"has_data\":").append(!remainder.components().isEmpty())
          .append('}');
    }
    out.append(",\"fits_inside_container_items\":").append(item.canFitInsideContainerItems())
        .append('}');
  }

  // -------------------------------------------------------------------------------------------
  // Entity facts (M10)
  // -------------------------------------------------------------------------------------------

  /** The static registries plus the data-driven ones loaded from the jar's built-in data pack. */
  static RegistryAccess FULL_REGISTRIES;

  /** Game rules with their defaults, for the probing level. */
  static GameRules GAME_RULES;

  /**
   * Loads the data-driven (world) registries from the server jar's built-in data pack the way a
   * server does at startup, binds the static registries' tags and returns both as one access.
   */
  static RegistryAccess loadFullRegistries() {
    MultiPackResourceManager resources = new MultiPackResourceManager(
        PackType.SERVER_DATA, List.<PackResources>of(ServerPacksSource.createVanillaPackSource().fullResources()));
    LayeredRegistryAccess<RegistryLayer> layers = RegistryLayer.createRegistryAccess();
    List<Registry.PendingTags<?>> staticTags =
        TagLoader.loadTagsForExistingRegistries(resources, layers.getLayer(RegistryLayer.STATIC));
    List<HolderLookup.RegistryLookup<?>> context = TagLoader.buildUpdatedLookups(
        layers.getAccessForLoading(RegistryLayer.WORLD), staticTags);
    RegistryAccess.Frozen world = RegistryDataLoader
        .load(resources, context, RegistryDataLoader.WORLD_REGISTRIES, Runnable::run).join();
    staticTags.forEach(Registry.PendingTags::apply);
    GAME_RULES = new GameRules(FeatureFlags.REGISTRY.allFlags());
    return new RegistryAccess.ImmutableRegistryAccess(
        Stream.concat(layers.getLayer(RegistryLayer.STATIC).registries(), world.registries()))
        .freeze();
  }

  /** How the probing level's random answers: 0 a real random, 1 lowest values, 2 highest. */
  static int randomMode;
  /** Whether draws of the probing level's random are recorded in `DRAWS` (until game rules are read). */
  static boolean recordDraws;
  /** The bounds of the recorded draws (-1 for any other kind of draw). */
  static final List<Integer> DRAWS = new ArrayList<>();
  static final RandomSource REAL_RANDOM = RandomSource.create(0);

  static final RandomSource LEVEL_RANDOM = (RandomSource) Proxy.newProxyInstance(
      DataProbe.class.getClassLoader(), new Class<?>[] {RandomSource.class}, new ScriptedRandom());

  static final class ScriptedRandom implements InvocationHandler {
    @Override
    public Object invoke(Object proxy, Method method, Object[] args) throws Throwable {
      String name = method.getName();
      switch (name) {
        case "hashCode": return System.identityHashCode(proxy);
        case "equals": return proxy == args[0];
        case "toString": return "DataProbe.ScriptedRandom";
        default: break;
      }
      if (randomMode == 0) {
        return method.invoke(REAL_RANDOM, args);
      }
      if (method.isDefault()) {
        return InvocationHandler.invokeDefault(proxy, method, args);
      }
      boolean high = randomMode == 2;
      boolean record = recordDraws && !gameRulesAsked;
      if (name.equals("nextInt") && args != null && args.length == 1) {
        int bound = (Integer) args[0];
        if (record) DRAWS.add(bound);
        return high ? bound - 1 : 0;
      }
      if (record && name.startsWith("next")) DRAWS.add(-1);
      switch (name) {
        case "fork": return proxy;
        case "forkPositional": return REAL_RANDOM.forkPositional();
        case "setSeed": return null;
        case "nextInt": return high ? Integer.MAX_VALUE : 0;
        case "nextLong": return high ? Long.MAX_VALUE : 0L;
        case "nextBoolean": return high;
        case "nextFloat": return high ? Math.nextDown(1f) : 0f;
        case "nextDouble": return high ? Math.nextDown(1d) : 0d;
        case "nextGaussian": return 0d;
        default: throw new UnsupportedOperationException("random " + name);
      }
    }
  }

  static int nextEntityId;
  static boolean gameRulesAsked;
  static final List<Entity> ADDED = new ArrayList<>();

  static Object UNSAFE;
  static Method ALLOCATE;

  /** An instance of `type` whose constructors never ran (fields hold their zero values). */
  static Object allocate(Class<?> type) throws Exception {
    if (ALLOCATE == null) {
      Class<?> unsafe = Class.forName("sun.misc.Unsafe");
      Field field = unsafe.getDeclaredField("theUnsafe");
      field.setAccessible(true);
      UNSAFE = field.get(null);
      ALLOCATE = unsafe.getMethod("allocateInstance", Class.class);
    }
    return ALLOCATE.invoke(UNSAFE, type);
  }

  static ServerLevel PROBE_LEVEL;

  static ServerLevel probeLevel() throws Exception {
    if (PROBE_LEVEL == null) PROBE_LEVEL = (ServerLevel) allocate(ProbeLevel.class);
    return PROBE_LEVEL;
  }

  static Method SPAWN_AFTER_BREAK;

  /**
   * `BlockState.spawnAfterBreak`: 26.4 added the breaking entity after the tool and the
   * experience flag, so the call is built from the method's own parameter count.
   */
  static void spawnAfterBreak(
      BlockState state, ServerLevel level, BlockPos pos, ItemStack tool, boolean dropExperience)
      throws Exception {
    if (SPAWN_AFTER_BREAK == null) {
      for (Method method : state.getClass().getMethods()) {
        if (method.getName().equals("spawnAfterBreak") && method.getParameterCount() >= 4) {
          SPAWN_AFTER_BREAK = method;
          break;
        }
      }
      if (SPAWN_AFTER_BREAK == null) throw new NoSuchMethodException("BlockState.spawnAfterBreak");
      SPAWN_AFTER_BREAK.setAccessible(true);
    }
    Object[] args = new Object[SPAWN_AFTER_BREAK.getParameterCount()];
    args[0] = level;
    args[1] = pos;
    args[2] = tool;
    args[3] = dropExperience;
    SPAWN_AFTER_BREAK.invoke(state, args);
  }

  /**
   * The experience every block drops when broken (`spawnAfterBreak` with experience allowed and
   * no tool), run once with every random draw at its lowest value and once at its highest. The
   * draws made before the drop reads the game rules are the provider's; a block drops experience
   * when the highest run awarded some. Output per such block: the amount of the lowest run
   * (`base`) and the bounds of the draws (`draws`): the amount is `base` plus one
   * `nextInt(bound)` per draw, in order.
   */
  void blockExperience() throws Exception {
    ServerLevel level = probeLevel();
    out.append(",\n\"block_experience\":[\n");
    boolean first = true;
    List<String> failedBlocks = new ArrayList<>();
    for (Block block : BuiltInRegistries.BLOCK) {
      String name = BuiltInRegistries.BLOCK.getKey(block).toString();
      int[] amount = new int[3];
      List<Integer> highDraws = List.of();
      List<Integer> lowDraws = List.of();
      boolean failed = false;
      for (int mode = 1; mode <= 2; mode++) {
        randomMode = mode;
        recordDraws = true;
        gameRulesAsked = false;
        DRAWS.clear();
        ADDED.clear();
        try {
          spawnAfterBreak(block.defaultBlockState(), level, ORIGIN, ItemStack.EMPTY, true);
        } catch (Throwable e) {
          failed = true;
          if (mode == 2) failedBlocks.add(name.substring(name.indexOf(':') + 1));
        }
        recordDraws = false;
        if (mode == 1) lowDraws = new ArrayList<>(DRAWS);
        else highDraws = new ArrayList<>(DRAWS);
        for (Entity e : ADDED) {
          if (e instanceof ExperienceOrb orb) amount[mode] += orb.getValue();
        }
      }
      randomMode = 0;
      ADDED.clear();
      if (amount[2] == 0) continue;
      if (failed) throw new IllegalStateException(name + ": experience run failed");
      if (!lowDraws.equals(highDraws)) {
        throw new IllegalStateException(name + ": experience draws differ " + lowDraws + " " + highDraws);
      }
      int span = 0;
      for (int bound : highDraws) {
        if (bound <= 0) throw new IllegalStateException(name + ": experience uses a non-integer draw");
        span += bound - 1;
      }
      if (amount[1] + span != amount[2]) {
        throw new IllegalStateException(name + ": experience " + amount[1] + ".." + amount[2]
            + " does not match the draws " + highDraws);
      }
      if (!first) out.append(",\n");
      first = false;
      out.append("{\"name\":").append(str(name))
          .append(",\"base\":").append(amount[1])
          .append(",\"draws\":").append(highDraws.toString().replace(" ", ""))
          .append('}');
    }
    out.append("\n]");
    System.err.println("DataProbe: blocks whose break run failed on the probing level (no experience): "
        + failedBlocks);
  }

  static String lower(Enum<?> value) {
    return value.name().toLowerCase(Locale.ROOT);
  }

  /** Every attribute in registry order. */
  void attributes() throws Exception {
    Field sentiment = Attribute.class.getDeclaredField("sentiment");
    sentiment.setAccessible(true);
    out.append(",\n\"attributes\":[\n");
    boolean first = true;
    for (Attribute attribute : BuiltInRegistries.ATTRIBUTE) {
      if (!first) out.append(",\n");
      first = false;
      if (!(attribute instanceof RangedAttribute ranged)) {
        throw new IllegalStateException(attribute.getDescriptionId() + " is not a ranged attribute");
      }
      out.append("{\"name\":").append(str(BuiltInRegistries.ATTRIBUTE.getKey(attribute).toString()))
          .append(",\"default\":").append(attribute.getDefaultValue())
          .append(",\"min\":").append(ranged.getMinValue())
          .append(",\"max\":").append(ranged.getMaxValue())
          .append(",\"syncable\":").append(attribute.isClientSyncable())
          .append(",\"sentiment\":").append(str(lower((Enum<?>) sentiment.get(attribute))))
          .append(",\"translation_key\":").append(str(attribute.getDescriptionId()))
          .append('}');
    }
    out.append("\n]");
  }

  /** A class by name, or null when this version does not have it. */
  static Class<?> optionalClass(String name) {
    try {
      return Class.forName(name);
    } catch (ClassNotFoundException e) {
      System.err.println("DataProbe: class " + name + " not found");
      return null;
    }
  }

  static boolean isA(Class<?> type, String name) {
    Class<?> other = optionalClass(name);
    return other != null && other.isAssignableFrom(type);
  }

  /** Paper's activation type of an entity class (`ActivationType.activationTypeFor`, by class). */
  static String activationType(Class<?> type) {
    String e = "net.minecraft.world.entity.";
    if (isA(type, e + "animal.fish.WaterAnimal") || isA(type, e + "animal.AgeableWaterCreature")
        || isA(type, e + "animal.nautilus.AbstractNautilus")) return "water";
    if (isA(type, e + "npc.villager.Villager")) return "villager";
    if (isA(type, e + "monster.Ghast") || isA(type, e + "monster.Phantom")) return "flying_monster";
    if (isA(type, e + "raid.Raider")) return "raider";
    if (isA(type, e + "monster.Enemy")) return "monster";
    if (isA(type, e + "PathfinderMob") || isA(type, e + "ambient.AmbientCreature")) return "animal";
    return "misc";
  }

  /**
   * Spigot's tracking-range class of an entity class (`TrackingRange.getEntityTrackingRange`):
   * `none` when vanilla's range is 0, `player`, `ender_dragon` (the view distance), `monster`,
   * `animal`, `misc`, `display` or `other`; the world config maps each class to blocks.
   */
  static String trackingClass(EntityType<?> type, Class<?> cls, String activation) {
    String e = "net.minecraft.world.entity.";
    if (type.clientTrackingRange() == 0) return "none";
    if (isA(cls, e + "player.Player")) return "player";
    if (isA(cls, e + "boss.enderdragon.EnderDragon")) return "ender_dragon";
    switch (activation) {
      case "raider": case "monster": case "flying_monster": return "monster";
      case "water": case "villager": case "animal": return "animal";
      default: break;
    }
    if (isA(cls, e + "decoration.ItemFrame") || isA(cls, e + "decoration.painting.Painting")
        || isA(cls, e + "item.ItemEntity") || isA(cls, e + "ExperienceOrb")) return "misc";
    if (isA(cls, e + "Display")) return "display";
    return "other";
  }

  /** The entity class of every entity type, from the generic type of `EntityTypes`' fields. */
  static Map<EntityType<?>, Class<?>> entityClasses() throws Exception {
    Map<EntityType<?>, Class<?>> classes = new IdentityHashMap<>();
    for (Field field : EntityTypes.class.getFields()) {
      if (!Modifier.isStatic(field.getModifiers()) || field.getType() != EntityType.class) continue;
      Type generic = field.getGenericType();
      if (!(generic instanceof ParameterizedType p) || !(p.getActualTypeArguments()[0] instanceof Class<?> c)) {
        throw new IllegalStateException("EntityTypes." + field.getName() + ": no entity class");
      }
      classes.put((EntityType<?>) field.get(null), c);
    }
    for (EntityType<?> type : BuiltInRegistries.ENTITY_TYPE) {
      if (!classes.containsKey(type)) {
        throw new IllegalStateException(BuiltInRegistries.ENTITY_TYPE.getKey(type) + ": no EntityTypes field");
      }
    }
    return classes;
  }

  /** A class name without the `net.minecraft.world.entity.` prefix. */
  static String className(Class<?> type) {
    String name = type.getName();
    String prefix = "net.minecraft.world.entity.";
    return name.startsWith(prefix) ? name.substring(prefix.length()) : name;
  }

  /** One synched data accessor: its declaring class and field. */
  record AccessorInfo(Class<?> owner, String field) {}

  static Field ITEMS_BY_ID;
  static Field INITIAL_VALUE;
  static Method DEFINE_SYNCHED_DATA;

  /** The accessor and the initial (define-time) value of every synched data item, by index. */
  static Object[][] synchedItems(SynchedEntityData data) throws Exception {
    Object[] items = (Object[]) ITEMS_BY_ID.get(data);
    Object[][] result = new Object[items.length][];
    for (int i = 0; i < items.length; i++) {
      SynchedEntityData.DataItem<?> item = (SynchedEntityData.DataItem<?>) items[i];
      result[i] = new Object[] {item.getAccessor(), INITIAL_VALUE.get(item)};
    }
    return result;
  }

  /**
   * Entity types, synched data layouts and player poses. Each type is built on the probing
   * level; when that fails (players need a server; a few types read more of the level) its
   * synched data comes from `defineSynchedData` run on an unconstructed instance, with the base
   * entity's values copied from a built entity (the air supply asked of the instance).
   */
  void entityTypes() throws Exception {
    ITEMS_BY_ID = SynchedEntityData.class.getDeclaredField("itemsById");
    ITEMS_BY_ID.setAccessible(true);
    INITIAL_VALUE = SynchedEntityData.DataItem.class.getDeclaredField("initialValue");
    INITIAL_VALUE.setAccessible(true);
    DEFINE_SYNCHED_DATA = Entity.class.getDeclaredMethod("defineSynchedData", SynchedEntityData.Builder.class);
    DEFINE_SYNCHED_DATA.setAccessible(true);
    ServerLevel level = probeLevel();
    Map<EntityType<?>, Class<?>> classes = entityClasses();

    // Build every type.
    List<EntityType<?>> types = new ArrayList<>();
    BuiltInRegistries.ENTITY_TYPE.forEach(types::add);
    Map<EntityType<?>, Object[][]> data = new IdentityHashMap<>();
    Map<EntityType<?>, String> failures = new LinkedHashMap<>();
    Object[][] reference = null;
    for (EntityType<?> type : types) {
      try {
        Entity entity = type.create(level, EntitySpawnReason.LOAD);
        if (entity == null) {
          failures.put(type, "create returned null");
          continue;
        }
        Object[][] items = synchedItems(entity.getEntityData());
        data.put(type, items);
        if (reference == null) reference = items;
      } catch (Throwable e) {
        failures.put(type, e.toString());
      }
    }
    if (reference == null) throw new IllegalStateException("no entity type could be built");

    // Accessors declared by every class of the hierarchies.
    Map<Object, AccessorInfo> accessors = new IdentityHashMap<>();
    for (Class<?> cls : classes.values()) {
      for (Class<?> c = cls; c != null && Entity.class.isAssignableFrom(c); c = c.getSuperclass()) {
        for (Field field : c.getDeclaredFields()) {
          if (Modifier.isStatic(field.getModifiers()) && field.getType() == EntityDataAccessor.class) {
            field.setAccessible(true);
            accessors.putIfAbsent(field.get(null), new AccessorInfo(c, field.getName()));
          }
        }
      }
    }

    // The types that could not be built.
    Field levelField = Entity.class.getDeclaredField("level");
    levelField.setAccessible(true);
    Field randomField = Entity.class.getDeclaredField("random");
    randomField.setAccessible(true);
    for (EntityType<?> type : types) {
      if (data.containsKey(type)) continue;
      Class<?> cls = classes.get(type);
      if (Modifier.isAbstract(cls.getModifiers()) && type == EntityTypes.PLAYER) cls = ServerPlayer.class;
      try {
        Entity instance = (Entity) allocate(cls);
        levelField.set(instance, level);
        randomField.set(instance, RandomSource.create(0));
        SynchedEntityData.Builder builder = new SynchedEntityData.Builder(instance);
        for (Object[] item : reference) {
          @SuppressWarnings("unchecked")
          EntityDataAccessor<Object> accessor = (EntityDataAccessor<Object>) item[0];
          AccessorInfo info = accessors.get(accessor);
          if (info == null || info.owner() != Entity.class) continue;
          Object value = info.field().equals("DATA_AIR_SUPPLY_ID") ? instance.getMaxAirSupply() : item[1];
          builder.define(accessor, value);
        }
        DEFINE_SYNCHED_DATA.invoke(instance, builder);
        data.put(type, synchedItems(builder.build()));
      } catch (Throwable e) {
        throw new IllegalStateException(BuiltInRegistries.ENTITY_TYPE.getKey(type)
            + ": no synched data (" + failures.get(type) + "; " + e + ")", e);
      }
    }

    System.err.println("DataProbe: entity types whose synched data came from an unconstructed instance: "
        + failures.keySet().stream().map(t -> BuiltInRegistries.ENTITY_TYPE.getKey(t).getPath()).toList());

    // Classes declaring accessors, parents first, and every accessor's values by type.
    List<Class<?>> dataClasses = new ArrayList<>();
    Map<Class<?>, Class<?>> dataParent = new HashMap<>();
    Map<EntityType<?>, Class<?>> typeDataClass = new IdentityHashMap<>();
    Map<Object, Map<EntityType<?>, String>> values = new IdentityHashMap<>();
    for (EntityType<?> type : types) {
      Object[][] items = data.get(type);
      Map<Class<?>, Boolean> declaring = new HashMap<>();
      for (int i = 0; i < items.length; i++) {
        AccessorInfo info = accessors.get(items[i][0]);
        if (info == null) {
          throw new IllegalStateException(BuiltInRegistries.ENTITY_TYPE.getKey(type)
              + ": synched data item " + i + " has no declared accessor");
        }
        if (((EntityDataAccessor<?>) items[i][0]).id() != i) throw new IllegalStateException("accessor id");
        declaring.put(info.owner(), true);
        values.computeIfAbsent(items[i][0], k -> new LinkedHashMap<>()).put(type, value(items[i][1]));
      }
      List<Class<?>> chain = new ArrayList<>();
      for (Class<?> c = classes.get(type); c != null && Entity.class.isAssignableFrom(c); c = c.getSuperclass()) {
        if (declaring.containsKey(c)) chain.add(0, c);
      }
      Class<?> parent = null;
      for (Class<?> c : chain) {
        if (!dataClasses.contains(c)) {
          dataClasses.add(c);
          dataParent.put(c, parent);
        } else if (dataParent.get(c) != parent) {
          throw new IllegalStateException(className(c) + ": two parents");
        }
        parent = c;
      }
      typeDataClass.put(type, parent);
    }

    // entity_types
    out.append(",\n\"entity_types\":[\n");
    for (int t = 0; t < types.size(); t++) {
      EntityType<?> type = types.get(t);
      Class<?> cls = classes.get(type);
      String activation = activationType(cls);
      EntityDimensions dims = type.getDimensions();
      if (t > 0) out.append(",\n");
      out.append("{\"name\":").append(str(BuiltInRegistries.ENTITY_TYPE.getKey(type).toString()))
          .append(",\"class\":").append(str(className(cls)))
          .append(",\"data_class\":").append(str(className(typeDataClass.get(type))))
          .append(",\"width\":").append(dims.width())
          .append(",\"height\":").append(dims.height())
          .append(",\"eye_height\":").append(dims.eyeHeight())
          .append(",\"fixed\":").append(dims.fixed())
          .append(",\"category\":").append(str(type.getCategory().getName()))
          .append(",\"client_tracking_range\":").append(type.clientTrackingRange())
          .append(",\"update_interval\":").append(type.hasUpdateInterval() ? Integer.toString(type.updateInterval()) : "null")
          .append(",\"track_deltas\":").append(type.trackDeltas())
          .append(",\"fire_immune\":").append(type.fireImmune())
          .append(",\"serializable\":").append(type.canSerialize())
          .append(",\"summonable\":").append(type.canSummon())
          .append(",\"spawn_far_from_player\":").append(type.canSpawnFarFromPlayer())
          .append(",\"tracking\":").append(str(trackingClass(type, cls, activation)))
          .append(",\"activation\":").append(str(activation))
          .append(",\"built\":").append(!failures.containsKey(type))
          .append(",\"attributes\":");
      if (DefaultAttributes.hasSupplier(type)) {
        @SuppressWarnings("unchecked")
        AttributeSupplier supplier = DefaultAttributes.getSupplier((EntityType<? extends LivingEntity>) type);
        out.append('[');
        boolean first = true;
        for (Attribute attribute : BuiltInRegistries.ATTRIBUTE) {
          Holder<Attribute> holder = BuiltInRegistries.ATTRIBUTE.wrapAsHolder(attribute);
          if (!supplier.hasAttribute(holder)) continue;
          if (!first) out.append(',');
          first = false;
          out.append('[').append(str(BuiltInRegistries.ATTRIBUTE.getKey(attribute).toString()))
              .append(',').append(supplier.getBaseValue(holder)).append(']');
        }
        out.append(']');
      } else {
        out.append("null");
      }
      out.append('}');
    }
    out.append("\n]");

    // entity_data
    out.append(",\n\"entity_data\":{\"serializers\":[");
    for (int id = 0; ; id++) {
      EntityDataSerializer<?> serializer = EntityDataSerializers.getSerializer(id);
      if (serializer == null) break;
      if (id > 0) out.append(',');
      out.append(str(serializerName(serializer)));
    }
    out.append("],\n\"classes\":[\n");
    Map<EntityType<?>, List<String>> overrides = new LinkedHashMap<>();
    for (int c = 0; c < dataClasses.size(); c++) {
      Class<?> cls = dataClasses.get(c);
      if (c > 0) out.append(",\n");
      Class<?> parent = dataParent.get(cls);
      out.append("{\"class\":").append(str(className(cls)))
          .append(",\"parent\":").append(parent == null ? "null" : str(className(parent)))
          .append(",\"fields\":[");
      // This class's accessors in index order.
      List<Object> own = new ArrayList<>();
      for (Map.Entry<Object, AccessorInfo> e : accessors.entrySet()) {
        if (e.getValue().owner() == cls && values.containsKey(e.getKey())) own.add(e.getKey());
      }
      own.sort((a, b) -> Integer.compare(((EntityDataAccessor<?>) a).id(), ((EntityDataAccessor<?>) b).id()));
      for (int f = 0; f < own.size(); f++) {
        EntityDataAccessor<?> accessor = (EntityDataAccessor<?>) own.get(f);
        Map<EntityType<?>, String> byType = values.get(accessor);
        // The class's default: the value of the first type of exactly this class, else the first type.
        String canonical = null;
        for (Map.Entry<EntityType<?>, String> e : byType.entrySet()) {
          if (classes.get(e.getKey()) == cls) {
            canonical = e.getValue();
            break;
          }
        }
        if (canonical == null) canonical = byType.values().iterator().next();
        for (Map.Entry<EntityType<?>, String> e : byType.entrySet()) {
          if (!e.getValue().equals(canonical)) {
            overrides.computeIfAbsent(e.getKey(), k -> new ArrayList<>())
                .add("[" + accessor.id() + "," + e.getValue() + "]");
          }
        }
        if (f > 0) out.append(',');
        out.append('[').append(accessor.id())
            .append(',').append(str(accessors.get(accessor).field()))
            .append(',').append(EntityDataSerializers.getSerializedId(accessor.serializer()))
            .append(',').append(canonical).append(']');
      }
      out.append("]}");
    }
    out.append("\n],\n\"overrides\":{");
    boolean first = true;
    for (Map.Entry<EntityType<?>, List<String>> e : overrides.entrySet()) {
      if (!first) out.append(',');
      first = false;
      out.append('\n').append(str(BuiltInRegistries.ENTITY_TYPE.getKey(e.getKey()).toString()))
          .append(":[").append(String.join(",", e.getValue())).append(']');
    }
    out.append("\n}}");

    // player_poses
    Class<?> avatar = Class.forName("net.minecraft.world.entity.Avatar");
    Field poses = avatar.getDeclaredField("POSES");
    poses.setAccessible(true);
    out.append(",\n\"player_poses\":{");
    first = true;
    for (Map.Entry<?, ?> e : ((Map<?, ?>) poses.get(null)).entrySet()) {
      EntityDimensions dims = (EntityDimensions) e.getValue();
      if (!first) out.append(',');
      first = false;
      out.append(str(lower((Pose) e.getKey()))).append(":[").append(dims.width()).append(',')
          .append(dims.height()).append(',').append(dims.eyeHeight()).append(']');
    }
    out.append('}');
  }

  static Map<Object, String> SERIALIZER_NAMES;

  /** The name of a synched data serializer: its `EntityDataSerializers` field, in lower case. */
  static String serializerName(EntityDataSerializer<?> serializer) throws Exception {
    if (SERIALIZER_NAMES == null) {
      SERIALIZER_NAMES = new IdentityHashMap<>();
      for (Field field : EntityDataSerializers.class.getDeclaredFields()) {
        if (Modifier.isStatic(field.getModifiers()) && EntityDataSerializer.class.isAssignableFrom(field.getType())) {
          field.setAccessible(true);
          SERIALIZER_NAMES.put(field.get(null), field.getName().toLowerCase(Locale.ROOT));
        }
      }
    }
    String name = SERIALIZER_NAMES.get(serializer);
    if (name == null) throw new IllegalStateException("unnamed serializer " + serializer);
    return name;
  }

  /** A synched data value as JSON (see `xtask/src/probe.rs` for the encoding). */
  static String value(Object v) {
    if (v == null) return "null";
    if (v instanceof Boolean || v instanceof Byte || v instanceof Integer || v instanceof Long) return v.toString();
    if (v instanceof Float f) return f.toString();
    if (v instanceof String s) return str(s);
    if (v instanceof Optional<?> o) return o.isPresent() ? value(o.get()) : "null";
    if (v instanceof OptionalInt o) return o.isPresent() ? Integer.toString(o.getAsInt()) : "null";
    if (v instanceof ItemStack stack) {
      return "{\"item\":" + str(BuiltInRegistries.ITEM.getKey(stack.getItem()).toString())
          + ",\"count\":" + stack.getCount() + "}";
    }
    if (v instanceof BlockState state) return "{\"state\":" + Block.BLOCK_STATE_REGISTRY.getId(state) + "}";
    if (v instanceof Enum<?> e) return str(lower(e));
    if (v instanceof Holder<?> h) {
      return h.unwrapKey().map(k -> str(k.identifier().toString())).orElse("{\"unknown\":\"direct holder\"}");
    }
    if (v instanceof Component c) return "{\"text\":" + str(c.getString()) + "}";
    if (v instanceof Rotations r) return "[" + r.x() + "," + r.y() + "," + r.z() + "]";
    if (v instanceof BlockPos p) return "[" + p.getX() + "," + p.getY() + "," + p.getZ() + "]";
    if (v instanceof org.joml.Vector3fc q) return "[" + q.x() + "," + q.y() + "," + q.z() + "]";
    if (v instanceof org.joml.Quaternionfc q) return "[" + q.x() + "," + q.y() + "," + q.z() + "," + q.w() + "]";
    if (v instanceof ParticleOptions p) return "{\"particle\":" + str(BuiltInRegistries.PARTICLE_TYPE.getKey(p.getType()).toString()) + "}";
    if (v instanceof Collection<?> list) {
      StringBuilder b = new StringBuilder("[");
      for (Object o : list) {
        if (b.length() > 1) b.append(',');
        b.append(value(o));
      }
      return b.append(']').toString();
    }
    if (v instanceof Record r) {
      // A record as an object of its components (villager data: type, profession, level).
      StringBuilder b = new StringBuilder("{");
      for (java.lang.reflect.RecordComponent c : r.getClass().getRecordComponents()) {
        if (b.length() > 1) b.append(',');
        try {
          Method accessor = c.getAccessor();
          accessor.setAccessible(true);
          b.append(str(c.getName())).append(':').append(value(accessor.invoke(r)));
        } catch (ReflectiveOperationException e) {
          throw new IllegalStateException(e);
        }
      }
      return b.append('}').toString();
    }
    // Anything else through its codec, when the class has one.
    for (Class<?> c = v.getClass(); c != null; c = c.getSuperclass()) {
      try {
        Field field = c.getField("CODEC");
        if (Modifier.isStatic(field.getModifiers()) && field.get(null) instanceof com.mojang.serialization.Codec<?> codec) {
          @SuppressWarnings("unchecked")
          com.mojang.serialization.Codec<Object> any = (com.mojang.serialization.Codec<Object>) codec;
          return "{\"codec\":" + any.encodeStart(com.mojang.serialization.JsonOps.INSTANCE, v).getOrThrow() + "}";
        }
      } catch (ReflectiveOperationException | RuntimeException e) {
        // Try the superclass.
      }
    }
    return "{\"unknown\":" + str(className(v.getClass())) + "}";
  }

  /** Every mob effect in registry order. */
  void mobEffects() throws Exception {
    Field sound = MobEffect.class.getDeclaredField("soundOnAdded");
    sound.setAccessible(true);
    out.append(",\n\"mob_effects\":[\n");
    boolean first = true;
    for (MobEffect effect : BuiltInRegistries.MOB_EFFECT) {
      Holder<MobEffect> holder = BuiltInRegistries.MOB_EFFECT.wrapAsHolder(effect);
      String name = BuiltInRegistries.MOB_EFFECT.getKey(effect).toString();
      if (!first) out.append(",\n");
      first = false;
      Optional<?> added = (Optional<?>) sound.get(effect);
      ParticleOptions particle = effect.createParticleOptions(new MobEffectInstance(holder));
      out.append("{\"name\":").append(str(name))
          .append(",\"category\":").append(str(lower(effect.getCategory())))
          .append(",\"color\":").append(effect.getColor())
          .append(",\"instantaneous\":").append(effect.isInstantaneous())
          .append(",\"blend_in\":").append(effect.getBlendInDurationTicks())
          .append(",\"blend_out\":").append(effect.getBlendOutDurationTicks())
          .append(",\"blend_out_advance\":").append(effect.getBlendOutAdvanceTicks())
          .append(",\"particle\":").append(str(BuiltInRegistries.PARTICLE_TYPE.getKey(particle.getType()).toString()))
          .append(",\"sound_on_added\":").append(added.isPresent()
              ? str(((net.minecraft.sounds.SoundEvent) added.get()).location().toString()) : "null")
          .append(",\"modifiers\":[");
      List<Object[]> base = new ArrayList<>();
      effect.createModifiers(0, (attribute, modifier) -> base.add(new Object[] {attribute, modifier}));
      List<Object[]> fourth = new ArrayList<>();
      effect.createModifiers(3, (attribute, modifier) -> fourth.add(new Object[] {attribute, modifier}));
      for (int i = 0; i < base.size(); i++) {
        @SuppressWarnings("unchecked")
        Holder<Attribute> attribute = (Holder<Attribute>) base.get(i)[0];
        AttributeModifier modifier = (AttributeModifier) base.get(i)[1];
        AttributeModifier scaled = (AttributeModifier) fourth.get(i)[1];
        if (scaled.amount() != modifier.amount() * 4) {
          throw new IllegalStateException(name + ": modifier amount does not scale with the level");
        }
        if (i > 0) out.append(',');
        out.append("{\"attribute\":").append(str(attribute.unwrapKey().orElseThrow().identifier().toString()))
            .append(",\"id\":").append(str(modifier.id().toString()))
            .append(",\"amount\":").append(modifier.amount())
            .append(",\"operation\":").append(str(modifier.operation().getSerializedName()))
            .append('}');
      }
      out.append("]}");
    }
    out.append("\n]");
  }

  /** Every potion in registry order with its effects. */
  void potions() {
    out.append(",\n\"potions\":[\n");
    boolean first = true;
    for (Potion potion : BuiltInRegistries.POTION) {
      if (!first) out.append(",\n");
      first = false;
      out.append("{\"name\":").append(str(BuiltInRegistries.POTION.getKey(potion).toString()))
          .append(",\"base_name\":").append(str(potion.name()))
          .append(",\"effects\":[");
      List<MobEffectInstance> effects = potion.getEffects();
      for (int i = 0; i < effects.size(); i++) {
        MobEffectInstance e = effects.get(i);
        if (i > 0) out.append(',');
        out.append("{\"effect\":").append(str(e.getEffect().unwrapKey().orElseThrow().identifier().toString()))
            .append(",\"duration\":").append(e.getDuration())
            .append(",\"amplifier\":").append(e.getAmplifier())
            .append(",\"ambient\":").append(e.isAmbient())
            .append(",\"visible\":").append(e.isVisible())
            .append(",\"show_icon\":").append(e.showIcon())
            .append('}');
      }
      out.append("]}");
    }
    out.append("\n]");
  }

  static String str(String s) {
    StringBuilder b = new StringBuilder("\"");
    for (char c : s.toCharArray()) {
      if (c == '"' || c == '\\') b.append('\\').append(c);
      else if (c < 0x20) b.append(String.format("\\u%04x", (int) c));
      else b.append(c);
    }
    return b.append('"').toString();
  }
}
