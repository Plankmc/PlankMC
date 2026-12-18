import java.lang.reflect.Field;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.TreeSet;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.atomic.AtomicReference;
import java.util.function.Supplier;
import net.minecraft.core.BlockPos;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.nbt.CompoundTag;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.level.GenerationChunkHolder;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.WorldGenRegion;
import net.minecraft.util.StaticCache2D;
import net.minecraft.world.level.ChunkPos;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.chunk.ChunkAccess;
import net.minecraft.world.level.chunk.ChunkGenerator;
import net.minecraft.world.level.chunk.ProtoChunk;
import net.minecraft.world.level.chunk.UpgradeData;
import net.minecraft.world.level.chunk.status.ChunkPyramid;
import net.minecraft.world.level.chunk.status.ChunkStatus;
import net.minecraft.world.level.chunk.status.ChunkStatusTasks;
import net.minecraft.world.level.chunk.status.ChunkStep;
import net.minecraft.world.level.chunk.status.WorldGenContext;
import net.minecraft.world.level.levelgen.Heightmap;
import net.minecraft.world.level.levelgen.blending.Blender;
import it.unimi.dsi.fastutil.shorts.ShortList;

/**
 * Oracle for M12 layer 6: boots the official dedicated server in-process (for real registries,
 * tags, templates and a real ServerLevel), then for each case builds its own proto chunks
 * through the real status tasks: biomes for 7x7, terrain for 5x5, and decorates the 3x3 around
 * the case chunk in a fixed order (z outer, x inner) with a tracing WorldGenRegion.
 *
 * Arguments: a list of cases "x,z" or "biome:<id>:<y>" (located near the origin).
 * System property dump=<caseIndex>:<featureId> prints every write of that feature.
 */
public final class DecorationGolden {
    static final long P = 0x100000001b3L;
    static String dump = System.getProperty("dump", "");
    static boolean fullHash = Boolean.getBoolean("fullhash");
    /** -Dstructures=true: run structure starts and references first and let decoration place structures. */
    static boolean structures = Boolean.getBoolean("structures");
    static java.io.PrintStream out;
    static {
        try {
            out = new java.io.PrintStream(new java.io.FileOutputStream(System.getProperty("out", "trace.txt")), false);
        } catch (java.io.IOException error) {
            throw new RuntimeException(error);
        }
    }

    static final class Holder extends GenerationChunkHolder {
        final ProtoChunk chunk;
        Holder(ProtoChunk chunk) { super(chunk.getPos()); this.chunk = chunk; }
        @Override public ChunkAccess getChunkIfPresentUnchecked(ChunkStatus status) {
            return chunk.getPersistedStatus().isOrAfter(status) ? chunk : null;
        }
        @Override public ChunkAccess getLatestChunk() { return chunk; }
        @Override protected void addSaveDependency(CompletableFuture<?> sync) {}
        @Override public int getTicketLevel() { return 0; }
        @Override public int getQueueLevel() { return 0; }
    }

    static final class Tracing extends WorldGenRegion {
        final String label;
        String current = null;
        boolean structure;
        int writes;
        long hash;
        Tracing(ServerLevel level, StaticCache2D<GenerationChunkHolder> cache, ChunkStep step, ChunkAccess center, String label) {
            super(level, cache, step, center);
            this.label = label;
        }
        void flush() {
            if (current != null && structure) {
                if (writes > 0) out.println("G " + label + " " + current + " " + writes + " " + hash);
            } else if (current != null) {
                out.println("T " + label + " " + current + " " + writes + " " + hash
                    + (fullHash ? " " + regionHash(this) : ""));
            }
            current = null;
        }
        @Override public void setCurrentlyGenerating(Supplier<String> supplier) {
            flush();
            if (supplier != null) {
                String text = supplier.get();
                structure = text.contains("worldgen/structure /");
                int slash = text.lastIndexOf(" / ");
                current = slash >= 0 ? text.substring(slash + 3, text.length() - 1) : text;
                writes = 0;
                hash = 0xcbf29ce484222325L;
            }
            super.setCurrentlyGenerating(supplier);
        }
        @Override public boolean setBlock(BlockPos pos, BlockState state, int flags, int limit) {
            boolean result = super.setBlock(pos, state, flags, limit);
            if (result && current != null) {
                int id = Block.BLOCK_STATE_REGISTRY.getId(state);
                writes++;
                hash = mix(mix(mix(mix(hash, pos.getX()), pos.getY()), pos.getZ()), id);
                if (java.util.Arrays.asList(dump.split(";")).contains(label.split(" ")[0] + ":" + current)) {
                    out.println("W " + pos.getX() + " " + pos.getY() + " " + pos.getZ() + " " + id + " " + state);
                }
            }
            return result;
        }
    }

    static long regionHash(Tracing region) {
        long hash = 0xcbf29ce484222325L;
        ChunkPos center = region.getCenter();
        for (int dz = -1; dz <= 1; dz++) {
            for (int dx = -1; dx <= 1; dx++) {
                long chunkHash = blockHash(region.getChunk(center.x() + dx, center.z() + dz));
                hash = mix(mix(hash, (int) chunkHash), (int) (chunkHash >>> 32));
            }
        }
        return hash;
    }

    static long mix(long hash, int value) {
        return (hash ^ value) * P;
    }

    static void sectionHashes(String prefix, ChunkAccess chunk) {
        ChunkPos pos = chunk.getPos();
        for (int section = 0; section < chunk.getSectionsCount(); section++) {
            var states = chunk.getSection(section).getStates();
            StringBuilder line = new StringBuilder(prefix + " " + pos.x() + " " + pos.z() + " " + (chunk.getMinSectionY() + section));
            StringBuilder names = new StringBuilder(prefix + "N " + pos.x() + " " + pos.z() + " " + (chunk.getMinSectionY() + section));
            for (int ly = 0; ly < 16; ly++) {
                long hash = 0xcbf29ce484222325L;
                long nameHash = 0xcbf29ce484222325L;
                for (int lz = 0; lz < 16; lz++) {
                    for (int lx = 0; lx < 16; lx++) {
                        var state = states.get(lx, ly, lz);
                        hash = mix(hash, Block.BLOCK_STATE_REGISTRY.getId(state));
                        for (byte b : state.toString().getBytes(java.nio.charset.StandardCharsets.UTF_8)) {
                            nameHash = (nameHash ^ (b & 0xffL)) * P;
                        }
                    }
                }
                line.append(' ').append(hash);
                names.append(' ').append(nameHash);
            }
            out.println(line);
            out.println(names);
        }
    }

    /** -Ddim=overworld (default) | the_nether | the_end, with or without the minecraft: prefix. */
    static ServerLevel levelFor(MinecraftServer server) {
        String dim = System.getProperty("dim", "overworld").replace("minecraft:", "");
        return switch (dim) {
            case "overworld" -> server.overworld();
            case "the_nether" -> server.getLevel(net.minecraft.world.level.Level.NETHER);
            case "the_end" -> server.getLevel(net.minecraft.world.level.Level.END);
            default -> throw new IllegalArgumentException("dim " + dim);
        };
    }

    static MinecraftServer findServer() throws Exception {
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
                    if (value instanceof AtomicReference<?> ref && ref.get() instanceof MinecraftServer server) {
                        return server;
                    }
                }
            }
            Thread.sleep(100);
        }
        throw new IllegalStateException("server thread not found");
    }

    final ServerLevel level;
    final ChunkGenerator generator;
    final WorldGenContext context;
    final Map<Long, Holder> holders = new HashMap<>();

    DecorationGolden(ServerLevel level) {
        this.level = level;
        this.generator = level.getChunkSource().getGenerator();
        this.context = new WorldGenContext(
            level, generator, level.getServer().getStructureTemplateManager(), level.getChunkSource().getLightEngine(),
            Runnable::run, pos -> {}
        );
    }

    Holder holder(int x, int z) {
        return holders.computeIfAbsent(ChunkPos.pack(x, z), key -> {
            ProtoChunk chunk = new ProtoChunk(
                new ChunkPos(x, z), UpgradeData.EMPTY, level, level.palettedContainerFactory(), null
            );
            chunk.setPersistedStatus(ChunkStatus.STRUCTURE_STARTS);
            chunk.setPersistedStatus(ChunkStatus.STRUCTURE_REFERENCES);
            return new Holder(chunk);
        });
    }

    StaticCache2D<GenerationChunkHolder> cache(int x, int z) {
        return StaticCache2D.create(x, z, 8, (cx, cz) -> holder(cx, cz));
    }

    static ChunkStep step(ChunkStatus status) {
        return ChunkPyramid.GENERATION_PYRAMID.getStepTo(status);
    }

    void noiseBiomes(int x, int z) {
        ProtoChunk chunk = holder(x, z).chunk;
        if (chunk.getPersistedStatus().isOrAfter(ChunkStatus.NOISE_BIOMES)) return;
        ChunkStatusTasks.generateNoiseBiomes(context, step(ChunkStatus.NOISE_BIOMES), cache(x, z), chunk).join();
        chunk.setPersistedStatus(ChunkStatus.NOISE_BIOMES);
    }

    void biomes(int x, int z) {
        ProtoChunk chunk = holder(x, z).chunk;
        if (chunk.getPersistedStatus().isOrAfter(ChunkStatus.BIOMES)) return;
        // 26.4 splits the noise biomes (4x4x4) from the block-resolution upscale.
        for (int dz = -1; dz <= 1; dz++) for (int dx = -1; dx <= 1; dx++) noiseBiomes(x + dx, z + dz);
        ChunkStatusTasks.upscaleBiomes(context, step(ChunkStatus.BIOMES), cache(x, z), chunk).join();
        chunk.setPersistedStatus(ChunkStatus.BIOMES);
    }

    void terrain(int x, int z) {
        ProtoChunk chunk = holder(x, z).chunk;
        if (chunk.getPersistedStatus().isOrAfter(ChunkStatus.TERRAIN)) return;
        for (int dz = -1; dz <= 1; dz++) for (int dx = -1; dx <= 1; dx++) biomes(x + dx, z + dz);
        ChunkStatusTasks.buildTerrain(context, step(ChunkStatus.TERRAIN), cache(x, z), chunk).join();
        chunk.setPersistedStatus(ChunkStatus.TERRAIN);
    }

    void decorate(int index, int x, int z) {
        ProtoChunk chunk = holder(x, z).chunk;
        for (int dz = -1; dz <= 1; dz++) for (int dx = -1; dx <= 1; dx++) terrain(x + dx, z + dz);
        Tracing region = new Tracing(level, cache(x, z), step(ChunkStatus.FEATURES), chunk, index + " " + x + " " + z);
        if (FILTER == null) {
            generator.applyBiomeDecoration(region, chunk, level.structureManager().forWorldGenRegion(region));
        } else {
            filteredDecoration(region, chunk);
        }
        region.flush();
        Blender.generateBorderTicks(region, chunk);
        chunk.setPersistedStatus(ChunkStatus.FEATURES);
    }

    static final java.util.regex.Pattern FILTER = System.getProperty("filter", "").isEmpty()
        ? null : java.util.regex.Pattern.compile(System.getProperty("filter"));

    /** The decoration loop of applyBiomeDecoration (structures disabled), placing only the
     *  placed features whose id matches FILTER. */
    @SuppressWarnings("unchecked")
    void filteredDecoration(Tracing region, ProtoChunk chunk) {
        try {
            ChunkPos centerPos = chunk.getPos();
            net.minecraft.core.SectionPos sectionPos = net.minecraft.core.SectionPos.of(centerPos, region.getMinSectionY());
            BlockPos origin = sectionPos.origin();
            Field stepsField = ChunkGenerator.class.getDeclaredField("featuresPerStep");
            stepsField.setAccessible(true);
            var featureList = ((Supplier<List<net.minecraft.world.level.biome.FeatureSorter.StepFeatureData>>) stepsField.get(generator)).get();
            Field getterField = ChunkGenerator.class.getDeclaredField("generationSettingsGetter");
            getterField.setAccessible(true);
            var getter = (java.util.function.Function<net.minecraft.core.Holder<net.minecraft.world.level.biome.Biome>, net.minecraft.world.level.biome.BiomeGenerationSettings>) getterField.get(generator);
            var random = new net.minecraft.world.level.levelgen.WorldgenRandom(
                new net.minecraft.world.level.levelgen.XoroshiroRandomSource(net.minecraft.world.level.levelgen.RandomSupport.generateUniqueSeed()));
            long decorationSeed = random.setDecorationSeed(region.getSeed(), origin.getX(), origin.getZ());
            java.util.Set<net.minecraft.core.Holder<net.minecraft.world.level.biome.Biome>> possible = new java.util.HashSet<>();
            for (int dz = -1; dz <= 1; dz++) {
                for (int dx = -1; dx <= 1; dx++) {
                    ChunkAccess near = region.getChunk(centerPos.x() + dx, centerPos.z() + dz);
                    for (var section : near.getSections()) section.getBiomes().getAll(possible::add);
                }
            }
            possible.retainAll(generator.getBiomeSource().possibleBiomes());
            var placer = new net.minecraft.world.level.levelgen.placement.FeaturePlacer(region, generator);
            var registry = level.registryAccess().lookupOrThrow(net.minecraft.core.registries.Registries.PLACED_FEATURE);
            int steps = Math.max(net.minecraft.world.level.levelgen.GenerationStep.Decoration.values().length, featureList.size());
            for (int step = 0; step < steps; step++) {
                if (step >= featureList.size()) continue;
                it.unimi.dsi.fastutil.ints.IntSet indices = new it.unimi.dsi.fastutil.ints.IntArraySet();
                var data = featureList.get(step);
                for (var biome : possible) {
                    var lists = getter.apply(biome).features();
                    if (step < lists.size()) {
                        lists.get(step).stream().map(net.minecraft.core.Holder::value).forEach(f -> indices.add(data.indexMapping().applyAsInt(f)));
                    }
                }
                int[] sorted = indices.toIntArray();
                java.util.Arrays.sort(sorted);
                for (int index : sorted) {
                    var feature = data.features().get(index);
                    String id = String.valueOf(registry.getKey(feature));
                    if (!FILTER.matcher(id).find()) continue;
                    random.setFeatureSeed(decorationSeed, index, step);
                    final String name = id;
                    region.setCurrentlyGenerating(() -> "ResourceKey[minecraft:worldgen/placed_feature / " + name + "]");
                    placer.placeWithBiomeCheck(feature, random, origin);
                }
            }
            region.setCurrentlyGenerating(null);
        } catch (ReflectiveOperationException error) {
            throw new RuntimeException(error);
        }
    }

    /** A block state as `name[key=value,...]` with the properties sorted: Plank's dump form. */
    @SuppressWarnings({"unchecked", "rawtypes"})
    static String stateName(BlockState state) {
        StringBuilder text = new StringBuilder(String.valueOf(BuiltInRegistries.BLOCK.getKey(state.getBlock())));
        java.util.TreeMap<String, String> properties = new java.util.TreeMap<>();
        for (var property : state.getProperties()) {
            properties.put(property.getName(), String.valueOf(state.getValue(property)));
        }
        if (!properties.isEmpty()) {
            text.append('[');
            boolean first = true;
            for (var entry : properties.entrySet()) {
                if (!first) text.append(',');
                first = false;
                text.append(entry.getKey()).append('=').append(entry.getValue());
            }
            text.append(']');
        }
        return text.toString();
    }

    static long blockHash(ChunkAccess chunk) {
        long hash = 0xcbf29ce484222325L;
        BlockPos.MutableBlockPos cursor = new BlockPos.MutableBlockPos();
        ChunkPos pos = chunk.getPos();
        for (int y = chunk.getMinY(); y <= chunk.getMaxY(); y++) {
            for (int z = 0; z < 16; z++) {
                for (int x = 0; x < 16; x++) {
                    int id = Block.BLOCK_STATE_REGISTRY.getId(
                        chunk.getBlockState(cursor.set(pos.getMinBlockX() + x, y, pos.getMinBlockZ() + z))
                    );
                    hash = mix(hash, id);
                }
            }
        }
        return hash;
    }

    static long heightHash(ChunkAccess chunk, Heightmap.Types type) {
        long hash = 0xcbf29ce484222325L;
        for (int z = 0; z < 16; z++) {
            for (int x = 0; x < 16; x++) {
                int value = !type.keepAfterWorldgen()
                    ? chunk.getOrCreateHeightmapUnprimed(type).getFirstAvailable(x, z)
                    : chunk.getHeight(type, x, z) + 1;
                hash = mix(hash, value);
            }
        }
        return hash;
    }

    /** Runs createStructures over (2*(refRadius+8)+1)^2 chunks and createReferences over (2*refRadius+1)^2. */
    void structuresPrepare(int cx, int cz, int refRadius) {
        var state = level.getChunkSource().getGeneratorState();
        var manager = level.structureManager();
        int startRadius = refRadius + 8;
        for (int dz = -startRadius; dz <= startRadius; dz++) {
            for (int dx = -startRadius; dx <= startRadius; dx++) {
                ProtoChunk chunk = holder(cx + dx, cz + dz).chunk;
                generator.createStructures(level.registryAccess(), state, manager, chunk,
                    context.structureManager(), level.dimension()).join();
            }
        }
        for (int dz = -refRadius; dz <= refRadius; dz++) {
            for (int dx = -refRadius; dx <= refRadius; dx++) {
                ProtoChunk chunk = holder(cx + dx, cz + dz).chunk;
                WorldGenRegion region = new WorldGenRegion(level, cache(cx + dx, cz + dz),
                    step(ChunkStatus.STRUCTURE_REFERENCES), chunk);
                generator.createReferences(region, manager.forWorldGenRegion(region), chunk);
            }
        }
    }

    static long text(long hash, String text) {
        for (byte b : text.getBytes(java.nio.charset.StandardCharsets.UTF_8)) hash = (hash ^ (b & 0xffL)) * P;
        return hash;
    }

    /** Noise biomes (4x4x4 cells), by name: Y, then Z, then X. */
    static long biomeHash(ProtoChunk chunk) {
        var biomes = chunk.getNoiseBiomeChunk();
        if (biomes == null) return 0;
        long hash = 0xcbf29ce484222325L;
        int minQuartY = chunk.getMinY() >> 2;
        for (int y = minQuartY; y < minQuartY + (chunk.getHeight() >> 2); y++) {
            for (int z = 0; z < 4; z++) {
                for (int x = 0; x < 4; x++) {
                    hash = text(hash, biomes.getNoiseBiome(x, y, z).unwrapKey().orElseThrow().identifier().toString());
                }
            }
        }
        return hash;
    }

    static String marks(ChunkAccess chunk) {
        long post = 0xcbf29ce484222325L;
        int count = 0;
        ShortList[] lists = chunk.getPostProcessing();
        for (int section = 0; section < lists.length; section++) {
            if (lists[section] == null) continue;
            for (int i = 0; i < lists[section].size(); i++) {
                post = mix(mix(post, section), lists[section].getShort(i));
                count++;
            }
        }
        return count + " " + post;
    }

    static <T> long tickHash(long hash, net.minecraft.world.ticks.ProtoChunkTicks<T> ticks, net.minecraft.core.Registry<T> registry) {
        for (var tick : ticks.scheduledTicks()) {
            hash = mix(mix(mix(mix(hash, tick.pos().getX()), tick.pos().getY()), tick.pos().getZ()), tick.delay());
            hash = text(hash, String.valueOf(registry.getKey(tick.type())));
        }
        return hash;
    }

    /** One line with everything a whole-chunk golden compares, and the block counts of -Dcount=a,b. */
    @SuppressWarnings("unchecked")
    void summary(int cx, int cz, String terrain) {
        ProtoChunk chunk = holder(cx, cz).chunk;
        StringBuilder line = new StringBuilder("X " + level.getSeed() + " " + cx + " " + cz + " " + blockHash(chunk) + " " + biomeHash(chunk));
        for (Heightmap.Types type : new Heightmap.Types[] {
            Heightmap.Types.WORLD_SURFACE_WG, Heightmap.Types.WORLD_SURFACE, Heightmap.Types.OCEAN_FLOOR_WG,
            Heightmap.Types.OCEAN_FLOOR, Heightmap.Types.MOTION_BLOCKING, Heightmap.Types.MOTION_BLOCKING_NO_LEAVES
        }) line.append(' ').append(heightHash(chunk, type));
        var fluids = (net.minecraft.world.ticks.ProtoChunkTicks<net.minecraft.world.level.material.Fluid>) chunk.getFluidTicks();
        var blocks = (net.minecraft.world.ticks.ProtoChunkTicks<Block>) chunk.getBlockTicks();
        long ticks = tickHash(0xcbf29ce484222325L, fluids, BuiltInRegistries.FLUID);
        ticks = tickHash(ticks, blocks, BuiltInRegistries.BLOCK);
        TreeSet<String> entities = new TreeSet<>();
        for (BlockPos pos : chunk.getBlockEntitiesPos()) {
            CompoundTag tag = chunk.getBlockEntityNbtForSaving(pos, level.registryAccess()).copy();
            if (tag.getStringOr("id", "").equals("DUMMY")) {
                // A placeholder: the full chunk creates the block's own entity from it.
                BlockState state = chunk.getBlockState(pos);
                var entity = ((net.minecraft.world.level.block.EntityBlock) state.getBlock()).newBlockEntity(pos, state);
                if (entity == null) continue;
                tag = entity.saveWithFullMetadata(level.registryAccess());
            }
            String id = tag.getStringOr("id", "");
            for (String key : new String[] {"id", "x", "y", "z", "components"}) tag.remove(key);
            entities.add(pos.getX() + " " + pos.getY() + " " + pos.getZ() + " " + id + " " + StructureGolden.canon(tag, false));
        }
        line.append(' ').append(marks(chunk)).append(' ').append(fluids.count()).append(' ').append(blocks.count()).append(' ').append(ticks)
            .append(' ').append(entities.size()).append(' ').append(StructureGolden.fnv(String.join("\n", entities)));
        out.println(line);
        out.println("XT " + cx + " " + cz + " " + terrain);
        if (Boolean.getBoolean("ticks")) {
            for (var tick : fluids.scheduledTicks()) out.println("XK fluid " + tick.pos().getX() + " " + tick.pos().getY() + " " + tick.pos().getZ() + " " + BuiltInRegistries.FLUID.getKey(tick.type()) + " " + tick.delay());
            for (var tick : blocks.scheduledTicks()) out.println("XK block " + tick.pos().getX() + " " + tick.pos().getY() + " " + tick.pos().getZ() + " " + BuiltInRegistries.BLOCK.getKey(tick.type()) + " " + tick.delay());
        }
        if (Boolean.getBoolean("blocks")) {
            // One line per layer, run-length coded: state id * count, Z then X.
            BlockPos.MutableBlockPos at = new BlockPos.MutableBlockPos();
            for (int y = chunk.getMinY(); y <= chunk.getMaxY(); y++) {
                StringBuilder row = new StringBuilder("XB " + y);
                int last = -1, run = 0;
                for (int i = 0; i <= 256; i++) {
                    int id = i == 256 ? -1 : Block.BLOCK_STATE_REGISTRY.getId(chunk.getBlockState(at.set(cx * 16 + i % 16, y, cz * 16 + i / 16)));
                    if (id != last && run > 0) { row.append(' ').append(last).append('*').append(run); run = 0; }
                    last = id;
                    run++;
                }
                out.println(row);
            }
        }
        String nameLayers = System.getProperty("nameLayers", "");
        if (!nameLayers.isEmpty()) {
            // One line per layer in [from,to], run-length coded by block name and properties
            // (sorted), Z then X: comparable with Plank's own dump.
            String[] range = nameLayers.split(",");
            int from = Integer.parseInt(range[0]);
            int to = range.length > 1 ? Integer.parseInt(range[1]) : from;
            BlockPos.MutableBlockPos at = new BlockPos.MutableBlockPos();
            for (int y = Math.max(from, chunk.getMinY()); y <= Math.min(to, chunk.getMaxY()); y++) {
                StringBuilder row = new StringBuilder("NY " + y);
                String last = null;
                int run = 0;
                for (int i = 0; i <= 256; i++) {
                    String text = i == 256 ? null : stateName(chunk.getBlockState(at.set(cx * 16 + i % 16, y, cz * 16 + i / 16)));
                    if (!java.util.Objects.equals(text, last) && run > 0) { row.append(' ').append(last).append('*').append(run); run = 0; }
                    last = text;
                    run++;
                }
                out.println(row);
            }
        }
        if (Boolean.getBoolean("entities")) for (String entity : entities) out.println("XE " + entity);
        String names = System.getProperty("count", "");
        if (!names.isEmpty()) {
            Map<String, Integer> counts = new HashMap<>();
            BlockPos.MutableBlockPos cursor = new BlockPos.MutableBlockPos();
            for (int y = chunk.getMinY(); y <= chunk.getMaxY(); y++)
                for (int z = 0; z < 16; z++)
                    for (int x = 0; x < 16; x++)
                        counts.merge(BuiltInRegistries.BLOCK.getKey(chunk.getBlockState(cursor.set(cx * 16 + x, y, cz * 16 + z)).getBlock()).getPath(), 1, Integer::sum);
            StringBuilder text = new StringBuilder("XN " + cx + " " + cz);
            for (String name : names.split(",")) text.append(' ').append(name).append('=').append(counts.getOrDefault(name, 0));
            out.println(text);
        }
    }

    /**
     * upscale:<chunk x>:<chunk z>:<range>:<count>: the block biomes of the first <count> chunks of
     * the square whose lowest and highest sections, and the blocks on the chunk's side faces in
     * both, hold several biomes. One line: the numbers of biomes in the lowest section, in the
     * highest and in the fullest one, then the hash of each section's 4096 names (Y, Z, X).
     */
    void upscaleCases(String arg) {
        String[] parts = arg.split(":");
        if (parts.length > 5) {
            upscaleFinished(parts);
            return;
        }
        int found = 0, range = Integer.parseInt(parts[3]);
        for (int i = 0; i < range * range && found < Integer.parseInt(parts[4]); i++) {
            int cx = Integer.parseInt(parts[1]) + i % range, cz = Integer.parseInt(parts[2]) + i / range;
            biomes(cx, cz);
            var sections = holder(cx, cz).chunk.getSections();
            StringBuilder hashes = new StringBuilder();
            int[] inside = new int[sections.length];
            boolean edges = true;
            int most = 0;
            for (int s = 0; s < sections.length; s++) {
                var all = new TreeSet<String>();
                var faces = new TreeSet<String>();
                long hash = 0xcbf29ce484222325L;
                for (int at = 0; at < 4096; at++) {
                    int x = at & 15, y = at >> 8, z = at >> 4 & 15;
                    String name = sections[s].getBiome(x, y, z).unwrapKey().orElseThrow().identifier().toString();
                    hash = text(hash, name);
                    all.add(name);
                    if (x == 0 || x == 15 || z == 0 || z == 15) faces.add(name);
                }
                inside[s] = all.size();
                most = Math.max(most, all.size());
                if ((s == 0 || s == sections.length - 1) && faces.size() < 2) edges = false;
                hashes.append(' ').append(hash);
            }
            if (!edges || most < 3) continue;
            found++;
            out.println("XU " + level.getSeed() + " " + cx + " " + cz + " " + inside[0] + " " + inside[sections.length - 1] + " " + most + hashes);
        }
        holders.clear();
    }

    /**
     * upscale:<chunk x>:<chunk z>:<range>:<count>:finished: the same for a chunk whose eight
     * neighbours are past the biomes step and have dropped their noise biomes. Only chunks where it
     * matters that such a neighbour answers above the world with its highest block, not with the
     * lowest block of its last cell: the number of blocks that decides, then the section hashes.
     */
    void upscaleFinished(String[] parts) {
        int found = 0, range = Integer.parseInt(parts[3]);
        for (int i = 0; i < range * range && found < Integer.parseInt(parts[4]); i++) {
            holders.clear();
            int cx = Integer.parseInt(parts[1]) + i % range, cz = Integer.parseInt(parts[2]) + i / range;
            for (int dz = -1; dz <= 1; dz++) for (int dx = -1; dx <= 1; dx++) if (dx != 0 || dz != 0) biomes(cx + dx, cz + dz);
            for (int dz = -1; dz <= 1; dz++) for (int dx = -1; dx <= 1; dx++) if (dx != 0 || dz != 0) holder(cx + dx, cz + dz).chunk.setNoiseBiomeChunk(null);
            biomes(cx, cz);
            ProtoChunk middle = holder(cx, cz).chunk;
            var own = middle.getNoiseBiomeChunk();
            int top = level.getMaxY(), differ = 0;
            var cellFirst = new net.minecraft.world.level.biome.CachedChunkBiomeResolver(
                middle,
                (x, y, z) -> x >> 2 == cx && z >> 2 == cz
                    ? own.getNoiseBiome(x, y, z)
                    : holder(x >> 2, z >> 2).chunk.getBiome(x * 4, Math.min(y, top >> 2) * 4, z * 4),
                net.minecraft.world.level.biome.BiomeManager.obfuscateSeed(level.getSeed())
            );
            for (int y = top - 3; y <= top; y++) for (int x = cx * 16; x < cx * 16 + 16; x++) for (int z = cz * 16; z < cz * 16 + 16; z++)
                if (!cellFirst.getBiome(x, y, z).equals(middle.getBiome(x, y, z))) differ++;
            if (differ == 0) continue;
            StringBuilder hashes = new StringBuilder();
            for (var section : holder(cx, cz).chunk.getSections()) {
                long hash = 0xcbf29ce484222325L;
                for (int at = 0; at < 4096; at++) hash = text(hash, section.getBiome(at & 15, at >> 8, at >> 4 & 15).unwrapKey().orElseThrow().identifier().toString());
                hashes.append(' ').append(hash);
            }
            found++;
            out.println("XF " + level.getSeed() + " " + cx + " " + cz + " " + differ + hashes);
        }
        holders.clear();
    }

    /**
     * ore:<feature>:<fill>:<seed>:<holes>: one ore at (-1, 0, -1) in a filled region, the twin of
     * run_ore in crates/plank-worldgen/tests/feature.rs. With holes=1 every block with
     * (x + 2y + 3z) mod 13 = 0 is air, so some of the rock touches air and some does not.
     */
    void oreCase(String arg) {
        String[] parts = arg.split(":");
        holders.clear();
        BlockState fill = BuiltInRegistries.BLOCK.getValue(net.minecraft.resources.Identifier.withDefaultNamespace(parts[2])).defaultBlockState();
        BlockState air = net.minecraft.world.level.block.Blocks.AIR.defaultBlockState();
        boolean holes = parts[4].equals("1");
        for (int cz = -2; cz <= 1; cz++) {
            for (int cx = -2; cx <= 1; cx++) {
                ProtoChunk chunk = holder(cx, cz).chunk;
                for (int y = chunk.getMinY(); y <= chunk.getMaxY(); y++) {
                    var section = chunk.getSection(chunk.getSectionIndex(y));
                    for (int z = 0; z < 16; z++) {
                        for (int x = 0; x < 16; x++) {
                            boolean hole = holes && Math.floorMod(cx * 16 + x + 2 * y + 3 * (cz * 16 + z), 13) == 0;
                            section.setBlockState(x, y & 15, z, hole ? air : fill, false);
                        }
                    }
                }
                chunk.setPersistedStatus(ChunkStatus.TERRAIN);
            }
        }
        WorldGenRegion region = new WorldGenRegion(level, cache(-1, -1), step(ChunkStatus.FEATURES), holder(-1, -1).chunk);
        var feature = level.registryAccess().lookupOrThrow(net.minecraft.core.registries.Registries.FEATURE)
            .getValue(net.minecraft.resources.Identifier.withDefaultNamespace(parts[1]));
        var random = new net.minecraft.world.level.levelgen.LegacyRandomSource(Long.parseLong(parts[3]));
        boolean placed = feature.place(region, generator, random, new BlockPos(-1, 0, -1));
        long tail = random.nextLong();
        long hash = 0xcbf29ce484222325L;
        int changed = 0;
        BlockPos.MutableBlockPos at = new BlockPos.MutableBlockPos();
        for (int y = -16; y <= 16; y++) {
            for (int z = -17; z <= 15; z++) {
                for (int x = -17; x <= 15; x++) {
                    BlockState state = holder(x >> 4, z >> 4).chunk.getBlockState(at.set(x, y, z));
                    if (state != fill && !state.isAir()) changed++;
                    hash = mix(hash, Block.BLOCK_STATE_REGISTRY.getId(state));
                }
            }
        }
        out.println("XO " + arg + " " + placed + " " + tail + " " + changed + " " + hash);
        holders.clear();
    }


    /** The first legacy draw of the chunk-generation pass (the decoration seed's nextFloat). */
    static float firstSpawnFloat(long seed, int cx, int cz) {
        net.minecraft.world.level.levelgen.WorldgenRandom random =
            new net.minecraft.world.level.levelgen.WorldgenRandom(
                new net.minecraft.world.level.levelgen.LegacyRandomSource(0));
        random.setDecorationSeed(seed, cx * 16, cz * 16);
        return random.nextFloat();
    }

    /** -Dspawn=true: light the decorated 3x3 and run the official chunk-generation creature pass. */
    void spawnCase(int index, int cx, int cz) {
        for (int dz = -1; dz <= 1; dz++) for (int dx = -1; dx <= 1; dx++) {
            ProtoChunk chunk = holder(cx + dx, cz + dz).chunk;
            ChunkStatusTasks.initializeLight(context, step(ChunkStatus.INITIALIZE_LIGHT), cache(cx + dx, cz + dz), chunk).join();
            chunk.setPersistedStatus(ChunkStatus.INITIALIZE_LIGHT);
        }
        for (int dz = -1; dz <= 1; dz++) for (int dx = -1; dx <= 1; dx++) {
            ProtoChunk chunk = holder(cx + dx, cz + dz).chunk;
            ChunkStatusTasks.light(context, step(ChunkStatus.LIGHT), cache(cx + dx, cz + dz), chunk).join();
            chunk.setPersistedStatus(ChunkStatus.LIGHT);
        }
        ProtoChunk center = holder(cx, cz).chunk;
        WorldGenRegion region = new WorldGenRegion(level, cache(cx, cz), step(ChunkStatus.SPAWN), center);
        int topY = center.getHeight(Heightmap.Types.MOTION_BLOCKING_NO_LEAVES, 8, 8);
        BlockPos top = new BlockPos(cx * 16 + 8, topY, cz * 16 + 8);
        BlockPos sourcePos = center.getPos().getWorldPosition().atY(region.getMaxY());
        String biome = region.getBiome(sourcePos).unwrapKey().map(key -> key.identifier().toString()).orElse("?");
        String surfaceBiome = region.getBiome(top).unwrapKey().map(key -> key.identifier().toString()).orElse("?");
        String midBiome = region.getBiome(new BlockPos(cx * 16 + 8, 0, cz * 16 + 8))
            .unwrapKey().map(key -> key.identifier().toString()).orElse("?");
        float firstFloat = firstSpawnFloat(level.getSeed(), cx, cz);
        float probability = region.environmentAttributes()
            .getValue(net.minecraft.world.attribute.EnvironmentAttributes.CREATURE_WORLD_GEN_SPAWN_PROBABILITY, sourcePos);
        out.println("SD " + index + " " + cx + " " + cz + " biome=" + biome + " surface=" + surfaceBiome
            + " mid=" + midBiome + " y=" + topY + " top=" + region.getBlockState(top)
            + " ycorner=" + sourcePos.getY() + " first=" + firstFloat + " prob=" + probability
            + " raw=" + region.getRawBrightness(top, 0));
        int before = center.getEntities().size();
        generator.spawnOriginalMobs(region);
        List<CompoundTag> entities = center.getEntities();
        out.println("S " + index + " " + (entities.size() - before));
        for (int i = before; i < entities.size(); i++) {
            CompoundTag tag = entities.get(i);
            String kind = tag.getStringOr("id", "");
            double x = 0, y = 0, z = 0;
            var pos = tag.getList("Pos").orElse(null);
            if (pos != null && pos.size() == 3) {
                x = pos.getDouble(0).orElse(0.0);
                y = pos.getDouble(1).orElse(0.0);
                z = pos.getDouble(2).orElse(0.0);
            }
            float yaw = 0;
            var rot = tag.getList("Rotation").orElse(null);
            if (rot != null && rot.size() == 2) yaw = rot.getFloat(0).orElse(0.0f);
            out.println("SE " + index + " " + kind + " "
                + Long.toHexString(Double.doubleToLongBits(x)) + ","
                + Long.toHexString(Double.doubleToLongBits(y)) + ","
                + Long.toHexString(Double.doubleToLongBits(z)) + ","
                + Integer.toHexString(Float.floatToIntBits(yaw)) + " "
                + StructureGolden.canon(tag, true));
        }
    }

    void runCase(int index, int cx, int cz) {
        holders.clear();
        if (structures) structuresPrepare(cx, cz, 3);
        out.println("CASE " + index + " " + level.getSeed() + " " + cx + " " + cz);
        for (int dz = -2; dz <= 2; dz++) {
            for (int dx = -2; dx <= 2; dx++) {
                terrain(cx + dx, cz + dz);
                ProtoChunk chunk = holder(cx + dx, cz + dz).chunk;
                out.println("R " + index + " " + (cx + dx) + " " + (cz + dz) + " " + blockHash(chunk)
                    + " " + heightHash(chunk, Heightmap.Types.OCEAN_FLOOR_WG)
                    + " " + heightHash(chunk, Heightmap.Types.WORLD_SURFACE_WG));
            }
        }
        if (Boolean.getBoolean("section_hash")) sectionHashes("RS", holder(cx, cz).chunk);
        String terrain = blockHash(holder(cx, cz).chunk) + " " + marks(holder(cx, cz).chunk);
        for (int dz = -1; dz <= 1; dz++) {
            for (int dx = -1; dx <= 1; dx++) {
                decorate(index, cx + dx, cz + dz);
            }
        }
        if (Boolean.getBoolean("spawn")) spawnCase(index, cx, cz);
        summary(cx, cz, terrain);
        ProtoChunk center = holder(cx, cz).chunk;
        if (Boolean.getBoolean("section_hash")) sectionHashes("RD", center);
        String layerDump = System.getProperty("layer_dump", "");
        if (!layerDump.isEmpty()) {
            String[] parts = layerDump.split(",");
            int sy = Integer.parseInt(parts[0]);
            int ly = Integer.parseInt(parts[1]);
            var states = center.getSection(sy - center.getMinSectionY()).getStates();
            StringBuilder line = new StringBuilder("LD " + cx + " " + cz + " " + sy + " " + ly);
            for (int lz = 0; lz < 16; lz++) {
                for (int lx = 0; lx < 16; lx++) {
                    var state = states.get(lx, ly, lz);
                    line.append(' ').append(Block.BLOCK_STATE_REGISTRY.getId(state)).append(':').append(state.toString().replace(' ', '_'));
                }
            }
            out.println(line);
        }
        StringBuilder heights = new StringBuilder();
        for (Heightmap.Types type : new Heightmap.Types[] {
            Heightmap.Types.WORLD_SURFACE_WG, Heightmap.Types.WORLD_SURFACE, Heightmap.Types.OCEAN_FLOOR_WG,
            Heightmap.Types.OCEAN_FLOOR, Heightmap.Types.MOTION_BLOCKING, Heightmap.Types.MOTION_BLOCKING_NO_LEAVES
        }) {
            heights.append(' ').append(heightHash(center, type));
        }
        out.println("C " + index + " " + cx + " " + cz + " " + blockHash(center) + heights);
        if (java.util.Arrays.asList(System.getProperty("center_dump", "").split(",")).contains(String.valueOf(index))) {
            BlockPos.MutableBlockPos cursor = new BlockPos.MutableBlockPos();
            for (int y = center.getMinY(); y <= center.getMaxY(); y++) {
                for (int lz = 0; lz < 16; lz++) {
                    for (int lx = 0; lx < 16; lx++) {
                        out.println("D " + index + " " + (cx * 16 + lx) + " " + y + " " + (cz * 16 + lz) + " "
                            + Block.BLOCK_STATE_REGISTRY.getId(center.getBlockState(cursor.set(cx * 16 + lx, y, cz * 16 + lz))));
                    }
                }
            }
        }
        long post = 0xcbf29ce484222325L;
        int postCount = 0;
        ShortList[] lists = center.getPostProcessing();
        boolean postList = java.util.Arrays.asList(System.getProperty("postlist", "").split(",")).contains(String.valueOf(index));
        for (int section = 0; section < lists.length; section++) {
            if (lists[section] == null) continue;
            for (int i = 0; i < lists[section].size(); i++) {
                post = mix(mix(post, section), lists[section].getShort(i));
                postCount++;
                if (postList) {
                    short packed = lists[section].getShort(i);
                    out.println("Q " + index + " " + (cx * 16 + (packed & 15)) + " " + ((section + center.getMinSectionY()) * 16 + ((packed >> 4) & 15)) + " " + (cz * 16 + ((packed >> 8) & 15)));
                }
            }
        }
        out.println("P " + index + " " + postCount + " " + post + " fluid_ticks=" + ((net.minecraft.world.ticks.ProtoChunkTicks<?>) center.getFluidTicks()).count()
            + " block_ticks=" + ((net.minecraft.world.ticks.ProtoChunkTicks<?>) center.getBlockTicks()).count());
        if (java.util.Arrays.asList(System.getProperty("ticklist", "").split(",")).contains(String.valueOf(index))) {
            // -Dticklist=<case>,...: every scheduled tick of the centre (TK <case> block|fluid x y z <type> <delay>).
            for (var tick : ((net.minecraft.world.ticks.ProtoChunkTicks<net.minecraft.world.level.block.Block>) center.getBlockTicks()).scheduledTicks()) {
                out.println("TK " + index + " block " + tick.pos().getX() + " " + tick.pos().getY() + " " + tick.pos().getZ() + " "
                    + net.minecraft.core.registries.BuiltInRegistries.BLOCK.getKey(tick.type()) + " " + tick.delay());
            }
            for (var tick : ((net.minecraft.world.ticks.ProtoChunkTicks<net.minecraft.world.level.material.Fluid>) center.getFluidTicks()).scheduledTicks()) {
                out.println("TK " + index + " fluid " + tick.pos().getX() + " " + tick.pos().getY() + " " + tick.pos().getZ() + " "
                    + net.minecraft.core.registries.BuiltInRegistries.FLUID.getKey(tick.type()) + " " + tick.delay());
            }
        }
        TreeSet<String> entities = new TreeSet<>();
        for (BlockPos pos : center.getBlockEntitiesPos()) {
            CompoundTag tag = center.getBlockEntityNbtForSaving(pos, level.registryAccess());
            entities.add(pos.getX() + " " + pos.getY() + " " + pos.getZ() + " " + tag);
        }
        for (String entity : entities) out.println("E " + index + " " + entity);
        if (structures) {
            var serial = net.minecraft.world.level.levelgen.structure.pieces.StructurePieceSerializationContext.fromLevel(level);
            CompoundTag starts = new CompoundTag();
            for (var entry : center.getAllStarts().entrySet()) {
                if (entry.getValue().getPieces().isEmpty()) continue;
                starts.put(String.valueOf(level.registryAccess().lookupOrThrow(net.minecraft.core.registries.Registries.STRUCTURE).getKey(entry.getKey())),
                    entry.getValue().createTag(serial, center.getPos()));
            }
            CompoundTag refs = new CompoundTag();
            for (var entry : center.getAllReferences().entrySet()) {
                long[] values = entry.getValue().toLongArray();
                java.util.Arrays.sort(values);
                refs.put(String.valueOf(level.registryAccess().lookupOrThrow(net.minecraft.core.registries.Registries.STRUCTURE).getKey(entry.getKey())),
                    new net.minecraft.nbt.LongArrayTag(values));
            }
            CompoundTag all = new CompoundTag();
            all.put("starts", starts);
            all.put("References", refs);
            out.println("K " + index + " " + starts.size() + " " + refs.size() + " " + StructureGolden.fnv(StructureGolden.canon(all, false)));
            if (Boolean.getBoolean("startDump")) out.println("KD " + index + " " + StructureGolden.canon(all, false));
            java.util.List<String> entityTexts = new ArrayList<>();
            for (CompoundTag tag : center.getEntities()) entityTexts.add(StructureGolden.canon(tag, true));
            java.util.Collections.sort(entityTexts);
            out.println("N " + index + " " + entityTexts.size() + " " + StructureGolden.fnv(String.join("\n", entityTexts)));
            if (Boolean.getBoolean("entityDump")) for (String text : entityTexts) out.println("NE " + index + " " + text);
            if (Boolean.getBoolean("entityDump")) for (int dz = -1; dz <= 1; dz++) for (int dx = -1; dx <= 1; dx++) { java.util.List<String> texts = new ArrayList<>(); for (CompoundTag tag : holder(cx + dx, cz + dz).chunk.getEntities()) texts.add(StructureGolden.canon(tag, true)); java.util.Collections.sort(texts); for (String text : texts) out.println("NX " + index + " " + (cx + dx) + " " + (cz + dz) + " " + text); }
        }
        out.flush();
    }



    public static void main(String[] args) throws Exception {
        net.minecraft.server.Main.main(new String[] {"--nogui"});
        MinecraftServer server = findServer();
        while (!server.isReady()) Thread.sleep(200);
        if (Boolean.getBoolean("worldspawn")) {
            BlockPos spawn = server.getWorldData().overworldData().getRespawnData().pos();
            ChunkPos origin = server.overworld().getChunkSource().getGenerator()
                .getOrigin(server.overworld().getChunkSource().randomState());
            out.println("SPAWN " + spawn.getX() + " " + spawn.getY() + " " + spawn.getZ());
            out.println("ORIGIN " + origin.x() + " " + origin.z());
            for (int dy = -3; dy <= 2; dy++) {
                BlockPos at = spawn.offset(0, dy, 0);
                out.println("SPAWN_BLOCK " + at.getX() + " " + at.getY() + " " + at.getZ() + " "
                    + server.overworld().getBlockState(at));
            }
            var chunkHere = server.overworld().getChunk(spawn.getX() >> 4, spawn.getZ() >> 4);
            for (var start : chunkHere.getAllStarts().keySet()) {
                out.println("SPAWN_START " + start);
            }
            out.flush();
        }
        DecorationGolden golden = new DecorationGolden(levelFor(server));
        if (Boolean.getBoolean("sorted")) {
            Field steps = ChunkGenerator.class.getDeclaredField("featuresPerStep");
            steps.setAccessible(true);
            @SuppressWarnings("unchecked")
            var list = ((Supplier<List<net.minecraft.world.level.biome.FeatureSorter.StepFeatureData>>) steps.get(golden.generator)).get();
            var registry = server.registryAccess().lookupOrThrow(net.minecraft.core.registries.Registries.PLACED_FEATURE);
            for (int step = 0; step < list.size(); step++) {
                var features = list.get(step).features();
                for (int i = 0; i < features.size(); i++) {
                    out.println("S " + step + " " + i + " " + registry.getKey(features.get(i)));
                }
            }
        }
        String terrainDump = System.getProperty("terrain_dump", "");
        if (!terrainDump.isEmpty()) {
            String[] parts = terrainDump.split(",");
            int x = Integer.parseInt(parts[0]);
            int z = Integer.parseInt(parts[1]);
            golden.terrain(x, z);
            ProtoChunk chunk = golden.holder(x, z).chunk;
            BlockPos.MutableBlockPos cursor = new BlockPos.MutableBlockPos();
            for (int y = chunk.getMinY(); y <= chunk.getMaxY(); y++) {
                for (int lz = 0; lz < 16; lz++) {
                    for (int lx = 0; lx < 16; lx++) {
                        BlockState state = chunk.getBlockState(cursor.set(x * 16 + lx, y, z * 16 + lz));
                        out.println("B " + (x * 16 + lx) + " " + y + " " + (z * 16 + lz) + " " + Block.BLOCK_STATE_REGISTRY.getId(state));
                    }
                }
            }
            golden.holders.clear();
        }

        String terrainPost = System.getProperty("terrain_post", "");
        if (!terrainPost.isEmpty()) {
            String[] parts = terrainPost.split(",");
            int x = Integer.parseInt(parts[0]);
            int z = Integer.parseInt(parts[1]);
            golden.terrain(x, z);
            ShortList[] lists = golden.holder(x, z).chunk.getPostProcessing();
            for (int section = 0; section < lists.length; section++) {
                if (lists[section] == null) continue;
                for (int i = 0; i < lists[section].size(); i++) {
                    short packed = lists[section].getShort(i);
                    out.println("TQ " + (x * 16 + (packed & 15)) + " " + ((section + golden.holder(x, z).chunk.getMinSectionY()) * 16 + ((packed >> 4) & 15)) + " " + (z * 16 + ((packed >> 8) & 15)));
                }
            }
            golden.holders.clear();
        }
        int index = 0;
        for (String arg : args) {
            int[] pos;
            if (arg.startsWith("ore:")) {
                try {
                    golden.oreCase(arg);
                } catch (Throwable error) {
                    out.println("FAIL " + arg + " " + error);
                    error.printStackTrace(out);
                }
                continue;
            }
            if (arg.startsWith("upscale:")) {
                golden.upscaleCases(arg);
                continue;
            }
            if (arg.startsWith("scan:")) {
                // scan:<biome>:<y>:<radius>:<limit>: locate the biome and run up to <limit>
                // chunks around it whose first pass draw is below 0.07.
                String[] parts = arg.split(":");
                String wanted = parts[1];
                int y = Integer.parseInt(parts[2]);
                int radius = Integer.parseInt(parts[3]);
                int limit = Integer.parseInt(parts[4]);
                var found = golden.level.findClosestBiome3d(
                    biome -> biome.unwrapKey().orElseThrow().identifier().getPath().equals(wanted),
                    new BlockPos(0, y, 0), 6400, 32, 64);
                if (found == null) {
                    out.println("FAIL " + arg + " no biome");
                    continue;
                }
                int bx = found.getFirst().getX() >> 4;
                int bz = found.getFirst().getZ() >> 4;
                out.println("XL " + wanted + " " + found.getFirst().getX() + " " + found.getFirst().getY()
                    + " " + found.getFirst().getZ() + " " + bx + "," + bz);
                List<int[]> picked = new ArrayList<>();
                for (int dz = -radius; dz <= radius; dz++) for (int dx = -radius; dx <= radius; dx++) {
                    int cx = bx + dx, cz = bz + dz;
                    if (firstSpawnFloat(golden.level.getSeed(), cx, cz) < 0.07F) {
                        picked.add(new int[] {dx * dx + dz * dz, cx, cz});
                    }
                }
                picked.sort((a, b) -> a[0] != b[0] ? Integer.compare(a[0], b[0]) : a[1] != b[1] ? Integer.compare(a[1], b[1]) : Integer.compare(a[2], b[2]));
                for (int i = 0; i < Math.min(limit, picked.size()); i++) {
                    int cx = picked.get(i)[1], cz = picked.get(i)[2];
                    try {
                        golden.runCase(index, cx, cz);
                    } catch (Throwable error) {
                        out.println("FAIL " + index + " " + cx + "," + cz + " " + error);
                    }
                    index++;
                }
                continue;
            }
            if (arg.startsWith("biome:")) {
                // biome:<path>:<y>: the chunk of the closest such biome, as /locate searches.
                String[] wanted = arg.split(":");
                var found = golden.level.findClosestBiome3d(
                    biome -> biome.unwrapKey().orElseThrow().identifier().getPath().equals(wanted[1]),
                    new BlockPos(0, Integer.parseInt(wanted[2]), 0), 6400, 32, 64);
                if (found == null) {
                    out.println("FAIL " + index++ + " no " + arg);
                    continue;
                }
                BlockPos at = found.getFirst();
                arg = (at.getX() >> 4) + "," + (at.getZ() >> 4);
                out.println("XL " + wanted[1] + " " + at.getX() + " " + at.getY() + " " + at.getZ() + " " + arg);
                if (Boolean.getBoolean("locate_only")) continue;
            }
            String[] parts = arg.split(",");
            pos = new int[] {Integer.parseInt(parts[0]), Integer.parseInt(parts[1])};
            try {
                golden.runCase(index, pos[0], pos[1]);
            } catch (Throwable error) {
                out.println("FAIL " + index + " " + error);
                error.printStackTrace(out);
            }
            index++;
        }
        out.flush();
        if (!Boolean.getBoolean("nohalt")) Runtime.getRuntime().halt(0);
    }
}
