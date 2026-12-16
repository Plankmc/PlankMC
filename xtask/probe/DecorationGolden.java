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

    void biomes(int x, int z) {
        ProtoChunk chunk = holder(x, z).chunk;
        if (chunk.getPersistedStatus().isOrAfter(ChunkStatus.BIOMES)) return;
        ChunkStatusTasks.generateBiomes(context, step(ChunkStatus.BIOMES), cache(x, z), chunk).join();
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
                    context.structureManager(), level.dimension());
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
        for (int dz = -1; dz <= 1; dz++) {
            for (int dx = -1; dx <= 1; dx++) {
                decorate(index, cx + dx, cz + dz);
            }
        }
        ProtoChunk center = holder(cx, cz).chunk;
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
                if (!entry.getValue().isValid()) continue;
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
            java.util.List<String> entityTexts = new ArrayList<>();
            for (CompoundTag tag : center.getEntities()) entityTexts.add(StructureGolden.canon(tag, true));
            java.util.Collections.sort(entityTexts);
            out.println("N " + index + " " + entityTexts.size() + " " + StructureGolden.fnv(String.join("\n", entityTexts)));
            if (Boolean.getBoolean("entityDump")) for (String text : entityTexts) out.println("NE " + index + " " + text);
            if (Boolean.getBoolean("entityDump")) for (int dz = -1; dz <= 1; dz++) for (int dx = -1; dx <= 1; dx++) { java.util.List<String> texts = new ArrayList<>(); for (CompoundTag tag : holder(cx + dx, cz + dz).chunk.getEntities()) texts.add(StructureGolden.canon(tag, true)); java.util.Collections.sort(texts); for (String text : texts) out.println("NX " + index + " " + (cx + dx) + " " + (cz + dz) + " " + text); }
        }
        out.flush();
    }

    int[] locate(String biome, int y) {
        int quartY = Math.floorDiv(y, 4);
        for (int radius = 0; radius <= 250; radius++) {
            for (int x = -radius; x <= radius; x++) {
                for (int z = -radius; z <= radius; z++) {
                    if (Math.max(Math.abs(x), Math.abs(z)) != radius) continue;
                    boolean all = true;
                    for (int dz = -1; dz <= 1 && all; dz++) {
                        for (int dx = -1; dx <= 1 && all; dx++) {
                            String name = level.getUncachedNoiseBiome(
                                Math.floorDiv((x + dx) * 16 + 8, 4), quartY, Math.floorDiv((z + dz) * 16 + 8, 4)
                            ).unwrapKey().orElseThrow().identifier().toString();
                            all = name.equals(biome);
                        }
                    }
                    if (all) return new int[] {x, z};
                }
            }
        }
        return null;
    }

    public static void main(String[] args) throws Exception {
        net.minecraft.server.Main.main(new String[] {"--nogui"});
        MinecraftServer server = findServer();
        while (!server.isReady()) Thread.sleep(200);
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
        String carveTrace = System.getProperty("carve_trace", "");
        if (!carveTrace.isEmpty()) {
            String[] parts = carveTrace.split(",");
            int cx = Integer.parseInt(parts[0]);
            int cz = Integer.parseInt(parts[1]);
            int y0 = Integer.parseInt(parts[2]);
            int y1 = Integer.parseInt(parts[3]);
            var ctx = new net.minecraft.world.level.levelgen.WorldGenerationContext(golden.generator, golden.level);
            int minY = ctx.getMinGenY() + 1;
            int maxY = ctx.getMinGenY() + ctx.getGenDepth() - 1 - 7;
            var carverLookup = golden.level.registryAccess().lookupOrThrow(net.minecraft.core.registries.Registries.CARVER);
            String[] names = {"cave", "cave_extra_underground", "canyon"};
            var random = new net.minecraft.world.level.levelgen.WorldgenRandom(new net.minecraft.world.level.levelgen.LegacyRandomSource(0L));
            java.util.BitSet seen = new java.util.BitSet();
            ChunkPos target = new ChunkPos(cx, cz);
            for (int dx = -8; dx <= 8; dx++) {
                for (int dz = -8; dz <= 8; dz++) {
                    ChunkPos source = new ChunkPos(cx + dx, cz + dz);
                    for (int index = 0; index < names.length; index++) {
                        var carver = carverLookup.getOrThrow(net.minecraft.resources.ResourceKey.create(
                            net.minecraft.core.registries.Registries.CARVER,
                            net.minecraft.resources.Identifier.withDefaultNamespace(names[index]))).value();
                        random.setLargeFeatureSeed(golden.level.getSeed() + index, source.x(), source.z());
                        if (carver.isStartChunk(random)) {
                            final int fi = index;
                            carver.carve(ctx, random, target, source, new net.minecraft.world.level.chunk.CarverOutput() {
                                public void carve(int x, int y, int z) {
                                    if (y < y0 || y > y1) return;
                                    int key = ((x * 16 + z) * 512) + (y + 64);
                                    if (seen.get(key)) return;
                                    seen.set(key);
                                    out.println("CV " + fi + " " + source.x() + " " + source.z() + " " + (cx * 16 + x) + " " + y + " " + (cz * 16 + z));
                                }
                                public int minY() { return minY; }
                                public int maxY() { return maxY; }
                            });
                        }
                    }
                }
            }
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
            if (arg.startsWith("biome:")) {
                String[] parts = arg.split(":");
                String biome = parts[1] + ":" + parts[2];
                pos = golden.locate(biome, Integer.parseInt(parts[3]));
                out.println("L " + index + " " + biome + " " + (pos == null ? "none" : pos[0] + " " + pos[1]));
                if (pos == null) { index++; continue; }
            } else {
                String[] parts = arg.split(",");
                pos = new int[] {Integer.parseInt(parts[0]), Integer.parseInt(parts[1])};
            }
            try {
                golden.runCase(index, pos[0], pos[1]);
            } catch (Throwable error) {
                out.println("FAIL " + index + " " + error);
                error.printStackTrace(out);
            }
            index++;
        }
        out.flush();
        Runtime.getRuntime().halt(0);
    }
}
