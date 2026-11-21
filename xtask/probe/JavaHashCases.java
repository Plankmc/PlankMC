// Plank's Java hash-order probe (M9 design D24, spike S6). Vanilla iterates a `HashSet` of block
// positions (the redstone wire's seven update sources) and a `HashMap` keyed by block positions
// (the piston's vacated positions), so the update order depends on how `java.util.HashMap`
// orders its entries. This program asks the JDK's own collections for those orders and prints
// them; `plank_game::util::java_hash` reproduces them and is tested against the output, which is
// committed as `tests/fixtures/26.3/m9/java_hash_cases.txt`. It is Plank's own code and needs no
// Minecraft jar: only its output is used (like the data probe, ADR 0013).
//
// The position key below stands in for vanilla's block position. Its equality compares the
// three coordinates; its hash code follows the formula vanilla documents for its integer vector
// type (block positions inherit it unchanged, Paper included): in 32-bit two's-complement
// arithmetic, hash = (y + 31 * z) * 31 + x, which the class computes in Horner form starting
// from z.
//
// Run in an `eclipse-temurin:25-jdk` container (the reflection that reads the table length needs
// `java.util` opened):
//
//   java --add-opens java.base/java.util=ALL-UNNAMED JavaHashCases.java <out.txt>
//
// Output (one case per line, `#` lines are comments; the header documents the format):
//
//   set X Y Z ORDER
//   map X Y Z | OPS | ORDER | cap CAP [tree]

import java.io.IOException;
import java.lang.reflect.Field;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Random;
import java.util.Set;

public final class JavaHashCases {
    /** A block position key: the three coordinates, compared and hashed as described above. */
    static final class Pos {
        final int x;
        final int y;
        final int z;

        Pos(int x, int y, int z) {
            this.x = x;
            this.y = y;
            this.z = z;
        }

        Pos offset(int dx, int dy, int dz) {
            return new Pos(x + dx, y + dy, z + dz);
        }

        @Override
        public boolean equals(Object other) {
            return other instanceof Pos p && p.x == x && p.y == y && p.z == z;
        }

        @Override
        public int hashCode() {
            int h = z;
            h = h * 31 + y;
            h = h * 31 + x;
            return h;
        }
    }

    /** Block position limits: 26 bits for x and z, 12 bits for y (the packed long layout). */
    static final int XZ_MIN = -(1 << 25);
    static final int XZ_MAX = (1 << 25) - 1;
    static final int Y_MIN = -(1 << 11);
    static final int Y_MAX = (1 << 11) - 1;

    /** The wire's insertion order: the centre, then below, above, north, south, west, east. */
    static final int[][] SEVEN = {
        {0, 0, 0}, {0, -1, 0}, {0, 1, 0}, {0, 0, -1}, {0, 0, 1}, {-1, 0, 0}, {1, 0, 0},
    };

    private final StringBuilder out = new StringBuilder();
    private int sets;
    private int maps;

    public static void main(String[] args) throws Exception {
        JavaHashCases cases = new JavaHashCases();
        cases.header();
        cases.setCases();
        cases.mapCases();
        cases.out.append("# end: ").append(cases.sets).append(" set cases, ")
            .append(cases.maps).append(" map cases\n");
        byte[] bytes = cases.out.toString().getBytes(StandardCharsets.UTF_8);
        if (args.length > 0) {
            Files.write(Path.of(args[0]), bytes);
        } else {
            System.out.write(bytes);
            System.out.flush();
        }
        System.err.println("JavaHashCases: " + cases.sets + " set cases, " + cases.maps
            + " map cases, " + bytes.length + " bytes");
    }

    private void header() {
        line("# Java HashSet/HashMap iteration orders of block positions (xtask/probe/JavaHashCases.java).");
        line("# java.version=" + System.getProperty("java.version") + " java.vendor="
            + System.getProperty("java.vendor"));
        line("# hash(x, y, z) = (y + 31*z)*31 + x in 32-bit two's complement; HashMap spreads h to");
        line("# h ^ (h >>> 16) and uses the low bits as the bucket index.");
        line("#");
        line("# set X Y Z ORDER");
        line("#   new HashSet<>(); add (X, Y, Z), then its neighbours below, above, north (z-1),");
        line("#   south (z+1), west (x-1), east (x+1): indices 0..6. ORDER lists the indices in");
        line("#   iteration order.");
        line("# map X Y Z | OPS | ORDER | cap CAP [tree]");
        line("#   new HashMap<>(), ops applied in turn: `+dx,dy,dz` puts a new key (X+dx, Y+dy, Z+dz;");
        line("#   a negative offset keeps its sign, `+-1,0,2`), numbered 0, 1, ... in put order; `-k`");
        line("#   removes key k; `=k` puts key k again (new value).");
        line("#   ORDER lists the key numbers in iteration order (`-` when empty); CAP is the table");
        line("#   length (0 before the first put); `tree` marks a table holding a treeified bucket.");
    }

    // ---------------------------------------------------------------------------------------
    // HashSet: the wire's seven positions
    // ---------------------------------------------------------------------------------------

    private void setCases() {
        line("# chosen positions (the design's worked examples, chunk corners, world limits)");
        int[][] chosen = {
            {0, 64, 0}, {-1, 64, -1}, {0, 0, 0}, {-1, -1, -1}, {0, -60, 0}, {1, -60, 1},
            {-1, -60, -1}, {15, -60, 15}, {16, -60, 16}, {-16, -60, -16}, {-17, -61, -17},
            {100, 64, -100}, {-100, 64, 100}, {1000, 70, -1000}, {12345, -12, -6789},
            {29999999, 319, 29999999}, {-30000000, -64, -30000000}, {29999999, -64, -30000000},
            {-30000000, 319, 29999999}, {XZ_MAX - 1, Y_MAX - 1, XZ_MAX - 1},
            {XZ_MIN + 1, Y_MIN + 1, XZ_MIN + 1}, {XZ_MAX - 1, 0, XZ_MIN + 1},
        };
        for (int[] p : chosen) {
            setCase(p[0], p[1], p[2]);
        }
        line("# every x, z in [-8, 8) at y = -60 (the flat test worlds' build height)");
        for (int x = -8; x < 8; x++) {
            for (int z = -8; z < 8; z++) {
                setCase(x, -60, z);
            }
        }
        line("# every x, z in [-4, 4) at y = 64 and y = -1");
        for (int y : new int[] {64, -1}) {
            for (int x = -4; x < 4; x++) {
                for (int z = -4; z < 4; z++) {
                    setCase(x, y, z);
                }
            }
        }
        line("# random positions (java.util.Random seed 263): 100 near the origin, 150 anywhere");
        Random random = new Random(263);
        for (int i = 0; i < 100; i++) {
            setCase(random.nextInt(2001) - 1000, random.nextInt(384) - 64, random.nextInt(2001) - 1000);
        }
        for (int i = 0; i < 150; i++) {
            setCase(
                XZ_MIN + 1 + random.nextInt(XZ_MAX - XZ_MIN - 1),
                Y_MIN + 1 + random.nextInt(Y_MAX - Y_MIN - 1),
                XZ_MIN + 1 + random.nextInt(XZ_MAX - XZ_MIN - 1));
        }
    }

    private void setCase(int x, int y, int z) {
        Pos centre = new Pos(x, y, z);
        List<Pos> inserted = new ArrayList<>();
        Set<Pos> set = new HashSet<>();
        for (int[] d : SEVEN) {
            Pos p = centre.offset(d[0], d[1], d[2]);
            inserted.add(p);
            set.add(p);
        }
        StringBuilder order = new StringBuilder();
        for (Pos p : set) {
            order.append(inserted.indexOf(p));
        }
        line("set " + x + " " + y + " " + z + " " + order);
        sets++;
    }

    // ---------------------------------------------------------------------------------------
    // HashMap: puts, removals and resizes
    // ---------------------------------------------------------------------------------------

    /** One map operation: a put of a new key, a removal or a repeated put of key `key`. */
    record Op(char kind, int key, int dx, int dy, int dz) {
        String text() {
            return switch (kind) {
                case '+' -> "+" + dx + "," + dy + "," + dz;
                default -> kind + Integer.toString(key);
            };
        }
    }

    private void mapCases() {
        Random random = new Random(2603);

        line("# piston-like lines from chosen origins: the n positions of a pushed line put (one case),");
        line("# then those that are also destinations of the line removed, last first (a second case)");
        int[][] origins = {{0, -60, 0}, {-1, -60, -1}, {5, -60, -3}, {-20, 64, 17}, {1000, 70, -1000}};
        int[][] directions = {{1, 0, 0}, {-1, 0, 0}, {0, 0, 1}, {0, 0, -1}, {0, 1, 0}, {0, -1, 0}};
        for (int[] o : origins) {
            for (int[] d : directions) {
                int n = 1 + random.nextInt(12);
                List<Op> ops = new ArrayList<>();
                for (int i = 0; i < n; i++) {
                    ops.add(new Op('+', i, d[0] * i, d[1] * i, d[2] * i));
                }
                mapCase(o[0], o[1], o[2], ops);
                // Positions 1..n-1 are destinations of other pushed blocks: removed last first.
                for (int i = n - 1; i >= 1; i--) {
                    ops.add(new Op('-', i, 0, 0, 0));
                }
                if (n > 1) {
                    mapCase(o[0], o[1], o[2], ops);
                }
            }
        }

        line("# random blobs: up to 13 keys within 3 blocks of a random origin, random removals and");
        line("# repeated puts");
        for (int c = 0; c < 60; c++) {
            int ox = c < 30 ? random.nextInt(65) - 32 : random.nextInt(2_000_001) - 1_000_000;
            int oy = random.nextInt(384) - 64;
            int oz = c < 30 ? random.nextInt(65) - 32 : random.nextInt(2_000_001) - 1_000_000;
            int n = 1 + random.nextInt(13);
            List<int[]> offsets = new ArrayList<>();
            while (offsets.size() < n) {
                int[] d = {random.nextInt(7) - 3, random.nextInt(7) - 3, random.nextInt(7) - 3};
                if (offsets.stream().noneMatch(e -> e[0] == d[0] && e[1] == d[1] && e[2] == d[2])) {
                    offsets.add(d);
                }
            }
            List<Op> ops = new ArrayList<>();
            List<Integer> present = new ArrayList<>();
            int next = 0;
            for (int[] d : offsets) {
                ops.add(new Op('+', next, d[0], d[1], d[2]));
                present.add(next++);
                if (random.nextInt(5) == 0 && !present.isEmpty()) {
                    int k = present.remove(random.nextInt(present.size()));
                    ops.add(new Op('-', k, 0, 0, 0));
                }
                if (random.nextInt(8) == 0 && !present.isEmpty()) {
                    ops.add(new Op('=', present.get(random.nextInt(present.size())), 0, 0, 0));
                }
            }
            int removals = random.nextInt(present.size() + 1);
            for (int i = 0; i < removals; i++) {
                int k = present.remove(random.nextInt(present.size()));
                ops.add(new Op('-', k, 0, 0, 0));
            }
            mapCase(ox, oy, oz, ops);
        }

        resizeCases();
    }

    /**
     * Designed collisions, each printed after every operation: a bucket that reaches 9 entries
     * in a table under 64 doubles the table (16 -> 32 -> 64) instead of treeifying, a doubling
     * splits a bucket into its low and high halves, the 13th key doubles a table of 16 by load
     * factor, and an 11th key in one bucket of a 64 table is treeified (marked `tree`).
     */
    private void resizeCases() {
        // Offsets within 15 blocks of the origin, grouped by bucket index in a table of 64.
        Map<Integer, List<int[]>> by64 = new HashMap<>();
        for (int y = -15; y <= 15; y++) {
            for (int z = -15; z <= 15; z++) {
                for (int x = -15; x <= 15; x++) {
                    by64.computeIfAbsent(bucket(new Pos(x, y, z), 64), k -> new ArrayList<>())
                        .add(new int[] {x, y, z});
                }
            }
        }

        line("# split: nine keys in bucket 5 of a table of 16, alternating between buckets 5 and 21");
        line("# of 32; the ninth doubles the table; then removals and a new key in the same bucket");
        List<int[]> low = by64.get(5);
        List<int[]> high = by64.get(21);
        List<Op> split = new ArrayList<>();
        for (int i = 0; i < 9; i++) {
            int[] d = (i % 2 == 0 ? low : high).get(i);
            split.add(new Op('+', i, d[0], d[1], d[2]));
        }
        split.add(new Op('-', 2, 0, 0, 0));
        split.add(new Op('-', 3, 0, 0, 0));
        int[] extra = low.get(40);
        split.add(new Op('+', 9, extra[0], extra[1], extra[2]));
        split.add(new Op('=', 0, 0, 0, 0));
        prefixes(split);

        line("# load factor: thirteen keys in thirteen buckets of a table of 16 (bucket 5i mod 16, so");
        line("# not in insertion order), every other one in the high half of 32; the thirteenth doubles it");
        List<Op> spread = new ArrayList<>();
        for (int i = 0; i < 13; i++) {
            int[] d = by64.get((i * 5) % 16 + (i % 2) * 16).get(i);
            spread.add(new Op('+', i, d[0], d[1], d[2]));
        }
        prefixes(spread);

        line("# double doubling: eleven keys in bucket 7 of a table of 64 (so also of 16 and 32): the");
        line("# ninth and tenth double the table, the eleventh treeifies the bucket");
        List<int[]> same = by64.get(7);
        List<Op> chain = new ArrayList<>();
        for (int i = 0; i < 11; i++) {
            int[] d = same.get(i * 3);
            chain.add(new Op('+', i, d[0], d[1], d[2]));
        }
        prefixes(chain);
    }

    private void prefixes(List<Op> ops) {
        for (int n = 1; n <= ops.size(); n++) {
            mapCase(0, 0, 0, ops.subList(0, n));
        }
    }

    private void mapCase(int x, int y, int z, List<Op> ops) {
        Pos origin = new Pos(x, y, z);
        Map<Pos, Integer> map = new HashMap<>();
        List<Pos> keys = new ArrayList<>();
        int value = 0;
        StringBuilder text = new StringBuilder();
        for (Op op : ops) {
            if (!text.isEmpty()) {
                text.append(' ');
            }
            text.append(op.text());
            switch (op.kind()) {
                case '+' -> {
                    Pos p = origin.offset(op.dx(), op.dy(), op.dz());
                    if (keys.contains(p) || keys.size() != op.key()) {
                        throw new IllegalStateException("bad put " + op.text());
                    }
                    keys.add(p);
                    map.put(p, value++);
                }
                case '-' -> {
                    if (map.remove(keys.get(op.key())) == null) {
                        throw new IllegalStateException("bad removal " + op.text());
                    }
                }
                case '=' -> {
                    if (map.put(keys.get(op.key()), value++) == null) {
                        throw new IllegalStateException("bad repeated put " + op.text());
                    }
                }
                default -> throw new IllegalStateException("op " + op.kind());
            }
        }
        StringBuilder order = new StringBuilder();
        for (Pos p : map.keySet()) {
            if (!order.isEmpty()) {
                order.append(' ');
            }
            order.append(keys.indexOf(p));
        }
        // The entry view iterates in the same order as the key view.
        int i = 0;
        List<Pos> entries = new ArrayList<>();
        for (Map.Entry<Pos, Integer> e : map.entrySet()) {
            entries.add(e.getKey());
        }
        for (Pos p : map.keySet()) {
            if (!entries.get(i++).equals(p)) {
                throw new IllegalStateException("entry order differs from key order");
            }
        }
        Object[] table = table(map);
        boolean tree = false;
        if (table != null) {
            for (Object node : table) {
                tree |= node != null && node.getClass().getName().endsWith("$TreeNode");
            }
        }
        line("map " + x + " " + y + " " + z + " | " + text + " | "
            + (order.isEmpty() ? "-" : order) + " | cap " + (table == null ? 0 : table.length)
            + (tree ? " tree" : ""));
        maps++;
    }

    /** The bucket of `p` in a table of `length` (a power of two). */
    static int bucket(Pos p, int length) {
        int h = p.hashCode();
        return (h ^ (h >>> 16)) & (length - 1);
    }

    /** The map's bucket array (null before the first put). */
    static Object[] table(Map<?, ?> map) {
        try {
            Field field = HashMap.class.getDeclaredField("table");
            field.setAccessible(true);
            return (Object[]) field.get(map);
        } catch (ReflectiveOperationException e) {
            throw new IllegalStateException("run with --add-opens java.base/java.util=ALL-UNNAMED", e);
        }
    }

    private void line(String text) {
        out.append(text).append('\n');
    }
}
