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
// Output (`out.json`): `sound_types` (every `SoundType` constant in declaration order, then any
// other instance a state uses), `shapes` (distinct box lists, optimized, in block units),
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

import java.lang.reflect.Field;
import java.lang.reflect.InvocationHandler;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
import java.lang.reflect.Proxy;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.IdentityHashMap;
import java.util.List;
import java.util.Map;
import java.util.Optional;

import net.minecraft.SharedConstants;
import net.minecraft.core.BlockPos;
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
import net.minecraft.world.level.block.SoundType;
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
  final IdentityHashMap<SoundType, Integer> soundIds = new IdentityHashMap<>();
  final List<String> soundNames = new ArrayList<>();
  final List<SoundType> sounds = new ArrayList<>();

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
      SoundType s = sounds.get(i);
      out.append("{\"name\":").append(str(soundNames.get(i)))
          .append(",\"volume\":").append(s.getVolume())
          .append(",\"pitch\":").append(s.getPitch())
          .append(",\"break\":").append(str(s.getBreakSound().location().toString()))
          .append(",\"step\":").append(str(s.getStepSound().location().toString()))
          .append(",\"place\":").append(str(s.getPlaceSound().location().toString()))
          .append(",\"hit\":").append(str(s.getHitSound().location().toString()))
          .append(",\"fall\":").append(str(s.getFallSound().location().toString()))
          .append('}');
    }
    out.append("\n],\n\"shapes\":[\n");
    for (int i = 0; i < shapes.size(); i++) {
      if (i > 0) out.append(",\n");
      out.append(shapes.get(i));
    }
    out.append("\n]}\n");
  }

  void collectSoundTypes() throws IllegalAccessException {
    for (Field field : SoundType.class.getDeclaredFields()) {
      int mods = field.getModifiers();
      if (Modifier.isStatic(mods) && Modifier.isPublic(mods) && field.getType() == SoundType.class) {
        SoundType type = (SoundType) field.get(null);
        if (!soundIds.containsKey(type)) {
          soundIds.put(type, sounds.size());
          soundNames.add(field.getName().toLowerCase(java.util.Locale.ROOT));
          sounds.add(type);
        }
      }
    }
  }

  int soundId(SoundType type) {
    Integer id = soundIds.get(type);
    if (id == null) {
      id = sounds.size();
      soundIds.put(type, id);
      soundNames.add("unnamed_" + id);
      sounds.add(type);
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
        .append(",\"sound\":").append(soundId(state.getSoundType()))
        .append(",\"dynamic\":").append(dynamic)
        .append(",\"ignite_odds\":").append(igniteOdds)
        .append(",\"burn_odds\":").append(burnOdds)
        .append(",\"ignited_by_lava\":").append(state.ignitedByLava());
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
