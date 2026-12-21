package dev.plank.seed;

import com.destroystokyo.paper.event.server.ServerTickEndEvent;
import java.io.BufferedWriter;
import java.io.IOException;
import java.lang.reflect.Field;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.HashMap;
import java.util.List;
import java.util.TreeMap;
import java.util.Map;
import ca.spottedleaf.moonrise.common.util.ThreadUnsafeRandom;
import net.minecraft.util.RandomSource;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.LivingEntity;
import net.minecraft.world.phys.Vec3;
import org.bukkit.Bukkit;
import org.bukkit.Location;
import org.bukkit.Material;
import org.bukkit.World;
import org.bukkit.command.CommandSender;
import org.bukkit.craftbukkit.CraftWorld;
import org.bukkit.craftbukkit.entity.CraftEntity;
import org.bukkit.entity.Animals;
import org.bukkit.entity.Ageable;
import org.bukkit.entity.Chicken;
import org.bukkit.entity.Cow;
import org.bukkit.entity.Player;
import org.bukkit.entity.Sheep;
import org.bukkit.event.EventHandler;
import org.bukkit.event.Listener;

/**
 * EXPERIMENTAL (lockstep differential spike): a deterministic scenario runner and per-tick state
 * dumper for the reference server. Test-only, like the rest of this plugin.
 *
 * <p>{@code /lockstep begin <seed> <ticks> <name> [scenario]} loads and force-loads the chunks
 * around the origin, removes every non-player entity, reseeds every random source the plugin
 * knows ({@link #reseedAll}), builds the scenario (a fenced pasture) with entities created in a
 * fixed order, then writes one record per entity for the state right after the setup (record 0)
 * and after each of the next {@code ticks} game ticks, to {@code plugins/PlankSeed/<name>.txt}.
 * {@code /lockstep status} answers {@code idle}, {@code running <n>} or {@code done <name>
 * <records>}.
 *
 * <p>Dump format, one line per entity and record, sorted by entity id, all numbers in Java's
 * shortest round-trip text: {@code t<record> <label> <type> uuid=.. pos=x,y,z mot=x,y,z yaw=..
 * pitch=.. head=.. ground=.. hp=.. age=.. love=.. egg=..}; one {@code t<record> #streams ..}
 * line per record holds the states of the entity random ({@code E}) and the level random
 * ({@code L}) so that an extra or missing draw shows up even when no entity moved. Labels are
 * assigned in spawn order, then in entity id order for entities that appear later.
 */
final class Lockstep implements Listener {
    private final PlankSeed plugin;
    private final Map<Integer, String> labels = new HashMap<>();
    private int nextLabel = 1;
    private BufferedWriter out;
    private World world;
    private String name;
    private int total;
    private int recorded;
    private long startTime;
    private long lastTime;

    Lockstep(PlankSeed plugin) {
        this.plugin = plugin;
    }

    boolean command(CommandSender sender, String[] args) {
        if (args.length == 0) {
            return false;
        }
        if (args[0].equals("status")) {
            sender.sendMessage(out != null ? "running " + recorded : name == null ? "idle" : "done " + name + " " + recorded);
            return true;
        }
        try {
            switch (args[0]) {
                case "init" -> {
                    // Test setup by commands (the real-server mode of the world lab): every
                    // activation range 0 before any entity is made, no scenario built here.
                    world = Bukkit.getWorlds().get(0);
                    activationRangesOff();
                    sender.sendMessage("init");
                    return true;
                }
                case "force" -> {
                    World w = Bukkit.getWorlds().get(0);
                    int x1 = Integer.parseInt(args[1]);
                    int z1 = Integer.parseInt(args[2]);
                    int x2 = Integer.parseInt(args[3]);
                    int z2 = Integer.parseInt(args[4]);
                    int n = 0;
                    for (int cx = Math.min(x1, x2); cx <= Math.max(x1, x2); cx++) {
                        for (int cz = Math.min(z1, z2); cz <= Math.max(z1, z2); cz++) {
                            w.getChunkAt(cx, cz, true);
                            w.setChunkForceLoaded(cx, cz, true);
                            n++;
                        }
                    }
                    sender.sendMessage("forced " + n);
                    return true;
                }
                case "seed" -> {
                    reseedAll(Long.parseLong(args[1]));
                    sender.sendMessage("seeded");
                    return true;
                }
                case "levelstate" -> {
                    Object random = ((CraftWorld) Bukkit.getWorlds().get(0)).getHandle().getRandom();
                    long value = -1;
                    for (String fieldName : new String[] {"seed", "value"}) {
                        Field field = find(random.getClass(), fieldName);
                        if (field != null) {
                            value = field.getLong(random);
                            break;
                        }
                    }
                    sender.sendMessage("levelstate " + value);
                    return true;
                }
                default -> {
                }
            }
        } catch (ReflectiveOperationException | RuntimeException e) {
            sender.sendMessage("error: " + e);
            return true;
        }
        if (!args[0].equals("begin") || args.length < 4) {
            return false;
        }
        if (out != null) {
            sender.sendMessage("busy");
            return true;
        }
        try {
            begin(Long.parseLong(args[1]), Integer.parseInt(args[2]), args[3], args.length > 4 ? args[4] : "pasture",
                    args.length > 5 && args[5].equals("count"));
            sender.sendMessage("begun " + args[3]);
        } catch (IOException | ReflectiveOperationException | RuntimeException e) {
            plugin.getLogger().warning("lockstep begin failed: " + e);
            sender.sendMessage("begin failed: " + e);
        }
        return true;
    }

    /** Reseeds every random source this plugin knows to be shared or per level; returns notes. */
    static List<String> reseedAll(long seed) throws ReflectiveOperationException {
        List<String> notes = new ArrayList<>();
        PlankSeed.reseed(seed, true);
        notes.add("entity random + level random");
        for (World w : Bukkit.getWorlds()) {
            Object level = ((CraftWorld) w).getHandle();
            Object chunkSource = ((CraftWorld) w).getHandle().getChunkSource();
            // The sound seed generator (only seen in packets), Moonrise's random-tick random and
            // its chunk shuffle random: private final fields, found by name up the hierarchy.
            for (String field : new String[] {"soundSeedGenerator", "simpleRandom"}) {
                notes.add(field + " " + (reseedField(level, field, seed) ? "reseeded" : "NOT FOUND"));
            }
            notes.add("shuffleRandom " + (reseedField(chunkSource, "shuffleRandom", seed) ? "reseeded" : "NOT FOUND"));
        }
        return notes;
    }

    private static Field find(Class<?> type, String name) {
        for (Class<?> c = type; c != null; c = c.getSuperclass()) {
            try {
                Field f = c.getDeclaredField(name);
                f.setAccessible(true);
                return f;
            } catch (NoSuchFieldException e) {
                // keep looking
            }
        }
        return null;
    }

    private static boolean reseedField(Object owner, String name, long seed) throws IllegalAccessException {
        Field f = find(owner.getClass(), name);
        if (f == null || !(f.get(owner) instanceof RandomSource random)) {
            return false;
        }
        random.setSeed(seed);
        return true;
    }

    /** The 48-bit state of a Java-style LCG random, or -1 when the field is not there. */
    private static long state(Object random) {
        Field f = find(random.getClass(), "value");
        try {
            return f == null ? -1 : f.getLong(random);
        } catch (IllegalAccessException e) {
            return -1;
        }
    }

    private Recording recording;
    private ERecording entityRecording;

    /** Sets every activation range to 0 (entities made from now on tick always). */
    private void activationRangesOff() throws ReflectiveOperationException {
        Object spigot = ((CraftWorld) world).getHandle().spigotConfig;
        for (String name : new String[] {"animalActivationRange", "monsterActivationRange", "raiderActivationRange",
                "miscActivationRange", "flyingMonsterActivationRange", "waterActivationRange", "villagerActivationRange"}) {
            spigot.getClass().getField(name).setInt(spigot, 0);
        }
    }

    private void begin(long seed, int ticks, String runName, String scenario, boolean count) throws IOException, ReflectiveOperationException {
        world = Bukkit.getWorlds().get(0);
        // Entity activation range: with no player near, an entity older than 200 ticks only
        // ticks every 20th tick (and the choice reads the server's loop counter, which runs
        // while frozen). A range of 0 makes every type tick always (entities made from now on).
        if (!scenario.equals("setup")) {
            activationRangesOff();
        }
        recording = null;
        entityRecording = null;
        if (count) {
            // Replaces the level random (a private final field) by an equivalent source that
            // records its draws by caller, to find what the reference draws that Plank does not.
            Object level = ((CraftWorld) world).getHandle();
            Field f = find(level.getClass(), "random");
            recording = new Recording(0L);
            f.set(level, recording);
            // The shared entity random too: entities made from now on take this one. Same
            // algorithm (Paper's is a ThreadUnsafeRandom subclass with the default nextDouble).
            entityRecording = new ERecording(0L);
            Entity.SHARED_RANDOM = entityRecording;
        }
        name = runName;
        total = ticks;
        recorded = 0;
        labels.clear();
        nextLabel = 1;
        if (!scenario.equals("setup")) {
            for (int cx = -2; cx <= 2; cx++) {
                for (int cz = -2; cz <= 2; cz++) {
                    world.getChunkAt(cx, cz, true);
                    world.setChunkForceLoaded(cx, cz, true);
                }
            }
            for (org.bukkit.entity.Entity e : world.getEntities()) {
                if (!(e instanceof Player)) {
                    e.remove();
                }
            }
        }
        List<String> notes = reseedAll(seed);
        Path dir = plugin.getDataFolder().toPath();
        Files.createDirectories(dir);
        out = Files.newBufferedWriter(dir.resolve(runName + ".txt"), StandardCharsets.UTF_8);
        out.write("# lockstep " + scenario + " seed=" + seed + " ticks=" + ticks + " reseeded: " + String.join("; ", notes) + "\n");
        if (scenario.equals("pasture")) {
            pasture();
        } else if (!scenario.equals("setup")) {
            throw new IllegalArgumentException("unknown scenario " + scenario);
        }
        startTime = world.getGameTime();
        lastTime = startTime;
        if (recording != null) {
            recording.reset();
        }
        out.write("# clock offset (loop counter - game time): " + (Bukkit.getCurrentTick() - startTime) + "\n");
        dump();
        if (recording != null) {
            recording.on = true;
            entityRecording.on = true;
        }
    }

    /** The entity random with the draws of each tick by caller (counting mode, first ticks only). */
    static final class ERecording extends ThreadUnsafeRandom {
        volatile boolean on;
        private final Map<String, Long> tick = new TreeMap<>();

        ERecording(long seed) {
            super(seed);
        }

        private synchronized void record() {
            StringBuilder where = new StringBuilder();
            int taken = 0;
            for (StackWalker.StackFrame fr : StackWalker.getInstance().walk(st -> st.toList())) {
                String cls = fr.getClassName();
                if (cls.startsWith("java.") || cls.startsWith("jdk.") || cls.startsWith("dev.plank.seed")
                        || cls.endsWith("ThreadUnsafeRandom") || cls.endsWith("BitRandomSource")
                        || cls.endsWith("util.RandomSource") || cls.endsWith("ERecording")) {
                    continue;
                }
                if (taken++ > 0) {
                    where.append(" < ");
                }
                where.append(cls.substring(cls.lastIndexOf('.') + 1)).append('.').append(fr.getMethodName());
                if (taken == 3) {
                    break;
                }
            }
            tick.merge(where.toString(), 1L, Long::sum);
        }

        synchronized String flush(int record) {
            if (tick.isEmpty()) {
                return "";
            }
            StringBuilder sb = new StringBuilder("# t").append(record).append(" E draws:");
            tick.forEach((k, v) -> sb.append(" | ").append(v).append(" x ").append(k));
            tick.clear();
            return sb.append('\n').toString();
        }

        @Override
        public int next(int bits) {
            if (on) {
                record();
            }
            return super.next(bits);
        }

        @Override
        public int nextInt() {
            if (on) {
                record();
            }
            return super.nextInt();
        }
    }

    /** The level random with a draw counter by caller (counting mode only). */
    static final class Recording extends ThreadUnsafeRandom {
        volatile boolean on;
        private final Map<String, Long> byCaller = new TreeMap<>();

        Recording(long seed) {
            super(seed);
        }

        synchronized void reset() {
            byCaller.clear();
        }

        private synchronized void record() {
            StringBuilder where = new StringBuilder();
            int taken = 0;
            for (StackWalker.StackFrame fr : StackWalker.getInstance().walk(st -> st.toList())) {
                String cls = fr.getClassName();
                if (cls.startsWith("java.") || cls.startsWith("jdk.") || cls.startsWith("dev.plank.seed")
                        || cls.endsWith("ThreadUnsafeRandom") || cls.endsWith("BitRandomSource")
                        || cls.endsWith("util.RandomSource") || cls.endsWith("Recording")) {
                    continue;
                }
                if (taken++ > 0) {
                    where.append(" < ");
                }
                where.append(cls.substring(cls.lastIndexOf('.') + 1)).append('.').append(fr.getMethodName());
                if (taken == 4) {
                    break;
                }
            }
            byCaller.merge(where.toString(), 1L, Long::sum);
        }

        synchronized String report() {
            StringBuilder sb = new StringBuilder();
            byCaller.forEach((k, v) -> sb.append("# L draws ").append(v).append(" x ").append(k).append('\n'));
            return sb.toString();
        }

        @Override
        public int next(int bits) {
            if (on) {
                record();
            }
            return super.next(bits);
        }

        @Override
        public int nextInt() {
            if (on) {
                record();
            }
            return super.nextInt();
        }
    }

    /** A 9 x 9 pen of oak fence around the point (7, 7); 6 cows, 4 hens, 2 sheep, 2 cows in love. */
    private void pasture() {
        int x0 = 2;
        int z0 = 2;
        int size = 11;
        int y = world.getHighestBlockYAt(x0 + size / 2, z0 + size / 2) + 1;
        for (int i = 0; i < size; i++) {
            for (int[] p : new int[][] {{x0 + i, z0}, {x0 + i, z0 + size - 1}, {x0, z0 + i}, {x0 + size - 1, z0 + i}}) {
                world.getBlockAt(p[0], y, p[1]).setType(Material.OAK_FENCE, false);
            }
        }
        // Fixed positions (no random in the plugin): a regular grid inside the pen.
        int slot = 0;
        for (int i = 0; i < 6; i++) {
            Cow cow = world.spawn(at(x0, z0, y, slot++), Cow.class);
            if (i < 2) {
                cow.setLoveModeTicks(600);
            }
        }
        for (int i = 0; i < 4; i++) {
            Chicken hen = world.spawn(at(x0, z0, y, slot++), Chicken.class);
            hen.setEggLayTime(200 + 700 * i);
        }
        for (int i = 0; i < 2; i++) {
            world.spawn(at(x0, z0, y, slot++), Sheep.class);
        }
    }

    private static Location at(int x0, int z0, int y, int slot) {
        // 4 columns, 3 rows: cells of 2 blocks, centred, inside the fence ring.
        return new Location(Bukkit.getWorlds().get(0), x0 + 2.5 + 2 * (slot % 4), y, z0 + 2.5 + 2 * (slot / 4), 0f, 0f);
    }

    @EventHandler
    public void onTickEnd(ServerTickEndEvent event) throws IOException {
        if (out == null) {
            return;
        }
        long now = world.getGameTime();
        if (now == lastTime) {
            // Frozen loop iteration or a tick that did not advance the world.
            return;
        }
        if (now != lastTime + 1) {
            out.write("# game time jumped from " + lastTime + " to " + now + "\n");
        }
        lastTime = now;
        recorded++;
        if (entityRecording != null && recorded <= 40) {
            out.write(entityRecording.flush(recorded));
        }
        dump();
        if (recorded >= total) {
            if (recording != null) {
                recording.on = false;
                out.write(recording.report());
            }
            out.close();
            out = null;
        }
    }

    private void dump() throws IOException {
        List<Entity> all = new ArrayList<>();
        Map<Entity, org.bukkit.entity.Entity> bukkit = new HashMap<>();
        for (org.bukkit.entity.Entity e : world.getEntities()) {
            if (e instanceof Player) {
                continue;
            }
            Entity handle = ((CraftEntity) e).getHandle();
            all.add(handle);
            bukkit.put(handle, e);
        }
        all.sort(Comparator.comparingInt(Entity::getId));
        out.write("t" + recorded + " #streams E=" + Long.toHexString(state(Entity.SHARED_RANDOM)) + " L="
                + Long.toHexString(state(((CraftWorld) world).getHandle().getRandom())) + " n=" + all.size() + "\n");
        for (Entity h : all) {
            org.bukkit.entity.Entity b = bukkit.get(h);
            String label = labels.computeIfAbsent(h.getId(), id -> "E" + nextLabel++);
            Vec3 p = h.position();
            Vec3 m = h.getDeltaMovement();
            StringBuilder s = new StringBuilder();
            s.append('t').append(recorded).append(' ').append(label).append(' ').append(b.getType().name().toLowerCase());
            s.append(" uuid=").append(h.getUUID());
            s.append(" pos=").append(p.x).append(',').append(p.y).append(',').append(p.z);
            s.append(" mot=").append(m.x).append(',').append(m.y).append(',').append(m.z);
            s.append(" yaw=").append(h.getYRot()).append(" pitch=").append(h.getXRot());
            s.append(" ground=").append(h.onGround());
            if (h instanceof LivingEntity living) {
                s.append(" head=").append(living.getYHeadRot()).append(" body=").append(living.yBodyRot)
                        .append(" hp=").append(living.getHealth());
            }
            if (h instanceof net.minecraft.world.entity.Mob mob) {
                net.minecraft.core.BlockPos target = mob.getNavigation().getTargetPos();
                s.append(" tgt=").append(target == null ? "-" : target.getX() + "," + target.getY() + "," + target.getZ());
            }
            if (b instanceof Ageable a) {
                s.append(" age=").append(a.getAge());
            }
            if (b instanceof Animals a) {
                s.append(" love=").append(a.getLoveModeTicks());
            }
            if (b instanceof Chicken c) {
                s.append(" egg=").append(c.getEggLayTime());
            }
            s.append('\n');
            out.write(s.toString());
        }
    }
}
