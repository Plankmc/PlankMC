package dev.plank.seed;

import java.lang.reflect.Field;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HashMap;
import java.util.Map;
import net.minecraft.util.RandomSource;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.level.levelgen.BitRandomSource;
import net.minecraft.world.level.levelgen.LegacyRandomSource;
import net.minecraft.world.level.levelgen.PositionalRandomFactory;
import org.bukkit.Bukkit;
import org.bukkit.World;
import org.bukkit.command.Command;
import org.bukkit.command.CommandSender;
import org.bukkit.craftbukkit.CraftWorld;
import org.bukkit.plugin.java.JavaPlugin;

/**
 * Test-only plugin of Plank's differential harness (spike X1 of M11a).
 *
 * <p>{@code /plankseed <long> [level]} reseeds Paper's shared entity random, so that the mobs
 * summoned afterwards draw a reproducible stream. Paper locks {@code SHARED_RANDOM.setSeed}
 * after its first call, so the lock flag is cleared by reflection first. With {@code level} the
 * random of every world is reseeded too.
 *
 * <p>Counting mode (the file {@code plugins/PlankSeed/counting} exists at startup) replaces the
 * shared random, before any entity exists, by an equivalent source that counts every draw by
 * caller. {@code /plankdraws} prints the counts and resets them.
 */
public final class PlankSeed extends JavaPlugin {
    @Override
    public void onLoad() {
        if (Files.exists(Path.of("plugins", "PlankSeed", "counting"))) {
            Entity.SHARED_RANDOM = new Counting();
            getLogger().info("counting mode: Entity.SHARED_RANDOM replaced");
        }
    }

    private Lockstep lockstep;

    @Override
    public void onEnable() {
        lockstep = new Lockstep(this);
        getServer().getPluginManager().registerEvents(lockstep, this);
    }

    @Override
    public boolean onCommand(CommandSender sender, Command command, String label, String[] args) {
        if (command.getName().equals("lockstep")) {
            return lockstep.command(sender, args);
        }
        if (command.getName().equals("plankseed")) {
            return seed(sender, args);
        }
        return draws(sender, args);
    }

    private boolean seed(CommandSender sender, String[] args) {
        if (args.length < 1) {
            return false;
        }
        long seed;
        try {
            seed = Long.parseLong(args[0]);
        } catch (NumberFormatException e) {
            return false;
        }
        try {
            reseed(seed, args.length > 1 && args[1].equals("level"));
        } catch (ReflectiveOperationException e) {
            sender.sendMessage("seed failed: " + e);
            return true;
        }
        if (Entity.SHARED_RANDOM instanceof Counting counting) {
            counting.reset();
        }
        sender.sendMessage("seeded " + seed + (args.length > 1 ? " +" + args[1] : ""));
        return true;
    }

    /** Reseeds the shared entity random and, with {@code level}, the random of every world. */
    static void reseed(long seed, boolean level) throws ReflectiveOperationException {
        RandomSource shared = Entity.SHARED_RANDOM;
        if (shared instanceof Counting counting) {
            counting.setSeed(seed);
        } else {
            try {
                Field locked = shared.getClass().getDeclaredField("locked");
                locked.setAccessible(true);
                locked.setBoolean(shared, false);
            } catch (NoSuchFieldException e) {
                // a replacement source (the lockstep plugin's recording one) has no lock
            }
            shared.setSeed(seed);
        }
        if (level) {
            for (World world : Bukkit.getWorlds()) {
                ((CraftWorld) world).getHandle().getRandom().setSeed(seed);
            }
        }
    }

    private boolean draws(CommandSender sender, String[] args) {
        if (!(Entity.SHARED_RANDOM instanceof Counting counting)) {
            sender.sendMessage("not in counting mode");
            return true;
        }
        String mode = args.length > 0 ? args[0] : "";
        switch (mode) {
            case "on" -> counting.enabled = true;
            case "off" -> counting.enabled = false;
            case "reset" -> counting.reset();
            default -> {
                sender.sendMessage(counting.report());
                counting.reset();
                return true;
            }
        }
        sender.sendMessage("ok " + mode);
        return true;
    }

    /** The shared random with a draw counter; the same algorithm as Paper's own class. */
    static final class Counting extends java.util.Random implements BitRandomSource {
        volatile boolean enabled;
        private final Map<String, Long> byCaller = new HashMap<>();
        private long total;

        synchronized void reset() {
            byCaller.clear();
            total = 0;
        }

        private static boolean plumbing(String cls) {
            return cls.startsWith("java.") || cls.startsWith("jdk.") || cls.startsWith("dev.plank.seed")
                    || cls.endsWith("BitRandomSource") || cls.endsWith("util.RandomSource");
        }

        private synchronized void record() {
            // One next() call is one draw; callers are the three frames above the plumbing.
            StringBuilder where = new StringBuilder();
            int taken = 0;
            for (StackWalker.StackFrame f : StackWalker.getInstance().walk(s -> s.toList())) {
                if (plumbing(f.getClassName())) {
                    continue;
                }
                if (taken++ > 0) {
                    where.append(" < ");
                }
                String cls = f.getClassName();
                where.append(cls.substring(cls.lastIndexOf('.') + 1)).append('.').append(f.getMethodName());
                if (taken == 3) {
                    break;
                }
            }
            String thread = Thread.currentThread().getName();
            if (!thread.equals("Server thread")) {
                where.insert(0, "[" + thread + "] ");
            }
            byCaller.merge(where.toString(), 1L, Long::sum);
            total++;
        }

        synchronized String report() {
            StringBuilder out = new StringBuilder("draws=").append(total);
            byCaller.entrySet().stream()
                    .sorted((a, b) -> Long.compare(b.getValue(), a.getValue()))
                    .limit(40)
                    .forEach(e -> out.append(" | ").append(e.getKey()).append(" x").append(e.getValue()));
            return out.toString();
        }

        @Override
        public int next(int bits) {
            if (enabled) {
                record();
            }
            return super.next(bits);
        }

        @Override
        public RandomSource fork() {
            return new LegacyRandomSource(this.nextLong());
        }

        @Override
        public PositionalRandomFactory forkPositional() {
            return new LegacyRandomSource.LegacyPositionalRandomFactory(this.nextLong());
        }

        @Override
        public int nextInt(int origin, int bound) {
            return BitRandomSource.super.nextInt(origin, bound);
        }

        @Override
        public long nextLong() {
            return BitRandomSource.super.nextLong();
        }

        @Override
        public int nextInt() {
            return BitRandomSource.super.nextInt();
        }

        @Override
        public int nextInt(int bound) {
            return BitRandomSource.super.nextInt(bound);
        }

        @Override
        public boolean nextBoolean() {
            return BitRandomSource.super.nextBoolean();
        }

        @Override
        public float nextFloat() {
            return BitRandomSource.super.nextFloat();
        }

        @Override
        public double nextDouble() {
            return BitRandomSource.super.nextDouble();
        }

        @Override
        public double nextGaussian() {
            return super.nextGaussian();
        }
    }
}
