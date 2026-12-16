import java.nio.charset.StandardCharsets;

import net.minecraft.nbt.ByteArrayTag;
import net.minecraft.nbt.ByteTag;
import net.minecraft.nbt.CompoundTag;
import net.minecraft.nbt.DoubleTag;
import net.minecraft.nbt.FloatTag;
import net.minecraft.nbt.IntArrayTag;
import net.minecraft.nbt.IntTag;
import net.minecraft.nbt.ListTag;
import net.minecraft.nbt.LongArrayTag;
import net.minecraft.nbt.LongTag;
import net.minecraft.nbt.ShortTag;
import net.minecraft.nbt.StringTag;
import net.minecraft.nbt.Tag;

/** The canonical text helpers DecorationGolden shares with the structure oracle. */
final class StructureGolden {
    private StructureGolden() {}

    static long fnv(String text) {
        long hash = 0xcbf29ce484222325L;
        for (byte b : text.getBytes(StandardCharsets.UTF_8)) {
            hash = (hash ^ (b & 0xffL)) * 0x100000001b3L;
        }
        return hash;
    }

    static String canon(Tag tag, boolean stripUuid) {
        StringBuilder text = new StringBuilder();
        canon(tag, stripUuid, text);
        return text.toString();
    }

    static void canon(Tag tag, boolean stripUuid, StringBuilder text) {
        switch (tag) {
            case CompoundTag compound -> {
                text.append('{');
                boolean first = true;
                for (String key : new java.util.TreeSet<>(compound.keySet())) {
                    if (stripUuid && key.equals("UUID")) continue;
                    if (!first) text.append(',');
                    first = false;
                    text.append(key).append(':');
                    canon(compound.get(key), stripUuid, text);
                }
                text.append('}');
            }
            case ListTag list -> {
                text.append('[');
                for (int i = 0; i < list.size(); i++) {
                    if (i > 0) text.append(',');
                    canon(list.get(i), stripUuid, text);
                }
                text.append(']');
            }
            case ByteTag value -> text.append(value.value()).append('b');
            case ShortTag value -> text.append(value.value()).append('s');
            case IntTag value -> text.append(value.value());
            case LongTag value -> text.append(value.value()).append('L');
            case FloatTag value -> text.append(String.format("%08x", Float.floatToRawIntBits(value.value()))).append('f');
            case DoubleTag value -> text.append(String.format("%016x", Double.doubleToRawLongBits(value.value()))).append('d');
            case StringTag value -> {
                text.append('"');
                for (char c : value.value().toCharArray()) {
                    if (c == '"' || c == '\\') text.append('\\');
                    text.append(c);
                }
                text.append('"');
            }
            case ByteArrayTag value -> {
                text.append("[B;");
                byte[] data = value.getAsByteArray();
                for (int i = 0; i < data.length; i++) text.append(i > 0 ? "," : "").append(data[i]);
                text.append(']');
            }
            case IntArrayTag value -> {
                text.append("[I;");
                int[] data = value.getAsIntArray();
                for (int i = 0; i < data.length; i++) text.append(i > 0 ? "," : "").append(data[i]);
                text.append(']');
            }
            case LongArrayTag value -> {
                text.append("[L;");
                long[] data = value.getAsLongArray();
                for (int i = 0; i < data.length; i++) text.append(i > 0 ? "," : "").append(data[i]);
                text.append(']');
            }
            default -> throw new IllegalStateException("unhandled tag " + tag.getClass());
        }
    }
}
